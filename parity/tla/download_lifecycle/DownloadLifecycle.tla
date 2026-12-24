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
(* live row. A worker runs on a clone (tracked_commands.rs:3775-3830) and  *)
(* only the merge makes its result visible (:3910-4014). Workers, the      *)
(* client, the clock and a crash interleave with everything. Merge,        *)
(* Persist and Finalize run in one poller arm with awaits in between, so   *)
(* `pend` blocks other poller actions until Persist ran, while a crash can *)
(* still land in between.                                                  *)
(*                                                                         *)
(* ABSTRACTIONS. Time is the `defer` flag (a backoff window is open) plus  *)
(* the Clock action that closes it; the delay ladder 30s/2m/5m/15m         *)
(* (app/integration/tracked_downloads.rs:212-219) is the counter `att`,    *)
(* saturated at Cap (= the 15 min step). Every modelled download is a      *)
(* Scryer grab (client_item.is_scryer_origin = TRUE) on a torrent client, *)
(* found by an automatic search for a wanted item: operator-queued and     *)
(* manual-replacement grabs, skip_reacquire and an unresolvable wanted     *)
(* item (RecordedOnly / RecordedNoReacquire, client_snapshot.rs:1715-1795) *)
(* are outside the population. The seeding gate                            *)
(* (app/import/seeding_gate.rs:437-569) is reduced to: with profile goals  *)
(* the goal decides alone (:536-548), without goals can_remove decides     *)
(* (:551-569); never_remove, the private rail and handoff only hold.       *)
(* The cleanup observes the client several awaits before it deletes        *)
(* (completed.rs:1007 -> results.rs:1031); the model reads can_remove at   *)
(* the delete step, so NoEarlyRemoval is about the observation Scryer      *)
(* acted on, not a client change inside that window (no client offers a   *)
(* conditional delete). Operator commands (MarkFailed, Ignore,             *)
(* MarkImported, RetryImport, Forget, manual import) are not modelled, so  *)
(* every property is about Scryer's automatic behaviour.                   *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Downloads,      \* model values
    Units,          \* the episodes/films one payload holds
    Cap,            \* attempts value whose delay is the 15 min cap
    MaxCrashes,     \* bound on process restarts (each one resets the backoff)
    \* Environment preconditions: what the world may do. Each one is how an
    \* upstream loop or a D100 finding starts (see the verify skill); since
    \* P49/P51 the code handles most of them, and the variant configs that
    \* switch one on are regression guards.
    MayLackGrabRow,         \* downloads that may carry the origin marker with no
                            \* download_submissions row (3d1424feb, F1)
    MayNeverVerify,         \* downloads whose verification may never pass (a pack
                            \* missing an episode; 60c7b15fb removed the series-movie
                            \* extras cause, verification.rs:770-792, :819)
    RepeatUpgradeCanHappen, \* a repeat pass resolves another destination and admission
                            \* takes the tie as an upgrade (058bf2c86 precondition; the
                            \* identical-incumbent guard now refuses it, upgrade.rs:145-181)
    HistoryCanRollOut,      \* the completed entry leaves the recent-history lookup
    ClientCanDropJob,       \* the user or a seed limit removes the job in qBittorrent
    DbCallsCanFail,         \* a fault (`fault`): a DB call in failure handling, the
                            \* gate's blocklist write, Persist, a failure worker panic,
                            \* or the identical-incumbent file read errs
    FaultsRepeat,           \* FALSE: at most ONE fault per behaviour; TRUE: faults never
                            \* stop (a DB outage), each retry may fail again (fork P56)
    ClientLimitBeforeGoal   \* qBittorrent's own share limit says removable while the
                            \* profile seed goal is still unmet

ASSUME Cap \in Nat /\ Cap >= 1 /\ MaxCrashes \in Nat
ASSUME MayLackGrabRow \subseteq Downloads /\ MayNeverVerify \subseteq Downloads

States == {"None", "Downloading", "Missing", "ImportPending", "Importing",
           "Imported", "ImportedSeeding", "ImportBlocked", "FailedPending", "Failed"}
\* `ng` = what the worker did to failed_without_grab_recheck: keep / clear / set
\* (a new no-grab answer, attempts + 1 and a window).
NoRes == [st |-> "none", att |-> 0, defer |-> FALSE, armed |-> FALSE, burned |-> FALSE, ng |-> "keep"]
ResType == [st: States \cup {"none"}, att: 0..Cap, defer: BOOLEAN, armed: BOOLEAN, burned: BOOLEAN,
            ng: {"keep", "clear", "set"}]

VARIABLES
    \* --- environment: qBittorrent and its history listing ---
    cl,         \* job state in the client; "gone" = not listed any more
    canRemove,  \* the client's removal verdict seeding.can_remove: none/false/true
    seedMet,    \* the persisted seed goal is met
    hist,       \* completed entry in the recent-history lookup: pending/visible/rolled
    grab,       \* a download_submissions grab row exists (failed_download.rs:180-187)
    nv,         \* this payload can never verify (fixed per behaviour)
    goals,      \* seed goals were persisted at grab (router.rs:1819-1912; fixed)
    fb,         \* verification may accept this payload as Fallback (verification.rs:172-195; fixed)
    outGone,    \* the job's folder is gone from disk (output_dir_is_gone, tracked_commands.rs)
    fault,      \* a fault DbCallsCanFail allows may still happen (see Fault)
    \* --- persisted (DB / library), survives Crash ---
    lib,        \* units whose library file is committed (import records + artifacts)
    dur,        \* download_identity_states tracked_state (+ reason import_gate_rejected = "failed_gate")
    legacy,     \* download_submissions.tracked_state written by failure handling
    cleanup,    \* download_cleanup intent: none / its tracked_state while pending / done
    bl,         \* release blocklisted
    reopened,   \* wanted scope reopened for a re-search
    dir,        \* an import request recorded the job's folder (imports.payload_json)
    \* --- memory, lost on Crash ---
    st,         \* TrackedDownload.state in the poller cache; "None" = no row
    att,        \* import_execution_retry.attempts (0 = None)
    defer,      \* import_execution_retry.next_retry_at > now
    wait,       \* waiting_for_completed_history
    burned,     \* burned_by_import_gate
    wk,         \* tracked_work_in_flight: none / import / import_rej (gate rejected, blocklist
                \* step done) / failed / failed_bl (failed, blocklist step done)
    res,        \* the worker clone's fields when it finished, NoRes while running
    pend,       \* merged result awaiting its persist in the same poller arm: none/terminal/blocked
    sw,         \* the acquisition sweep's failure pass: none / bl (blocklist step done) /
                \* st (Failed state written, reopen next)
    ngAtt,      \* failed_without_grab_recheck.attempts (0 = None; fork P51 F1)
    ngDefer,    \* failed_without_grab_recheck.next_retry_at > now
    fAtt,       \* TrackedDownloadService.failure_retry attempts (0 = None; fork P56)
    fDefer,     \* failure_retry next_retry_at > now
    \* --- auxiliary, for the properties only (never read by a code action) ---
    armed,      \* a backoff window was scheduled and no dispatch consumed it yet
    ngWaited,   \* the no-grab window opened by the last no-grab answer has elapsed
                \* (NgClock since that answer merged; NgAtCap)
    fWaited,    \* the failure-retry window opened by the last unconfirmed failure pass
                \* has elapsed (FClock since that result merged; FAtCap)
    stallFp,    \* the live FailedPending was set by the stall timeout and its
                \* failure result is not merged yet (Quiet's stall clause)
    selfUp,     \* a pass rewrote a unit the library already held, as its own upgrade
    badRemoval, \* Scryer removed the client entry when the removal was not allowed
    rejected,   \* the import gate rejected the payload (UnwantedExecutables, post-download gate)
    acc,        \* verification accepted an import pass (Proven or Fallback)
    crashes

world == <<cl, canRemove, seedMet, hist, grab, nv, goals, fb, outGone>>
env  == <<world, fault>>
dbv  == <<lib, dir, dur, legacy, cleanup, bl, reopened>>
mem  == <<st, att, defer, wait, burned, wk, res, pend, sw, ngAtt, ngDefer, fAtt, fDefer>>
aux  == <<armed, ngWaited, fWaited, stallFp, selfUp, badRemoval, rejected, acc, crashes>>
vars == <<env, dbv, mem, aux>>

TypeOK ==
    /\ cl \in [Downloads -> {"downloading", "stalled", "completed", "failed", "gone"}]
    /\ canRemove \in [Downloads -> {"none", "false", "true"}]
    /\ seedMet \in [Downloads -> BOOLEAN]
    /\ hist \in [Downloads -> {"pending", "visible", "rolled"}]
    /\ grab \in [Downloads -> BOOLEAN]
    /\ nv \in [Downloads -> BOOLEAN]
    /\ goals \in [Downloads -> BOOLEAN]
    /\ fb \in [Downloads -> BOOLEAN]
    /\ outGone \in [Downloads -> BOOLEAN]
    /\ fault \in [Downloads -> BOOLEAN]
    /\ lib \in [Downloads -> SUBSET Units]
    /\ dur \in [Downloads -> {"none", "imported", "imported_seeding", "failed", "failed_gate", "import_blocked"}]
    /\ legacy \in [Downloads -> {"none", "failed"}]
    /\ cleanup \in [Downloads -> {"none", "imported", "imported_seeding", "failed", "done"}]
    /\ bl \in [Downloads -> BOOLEAN]
    /\ reopened \in [Downloads -> BOOLEAN]
    /\ dir \in [Downloads -> BOOLEAN]
    /\ st \in [Downloads -> States]
    /\ att \in [Downloads -> 0..Cap]
    /\ defer \in [Downloads -> BOOLEAN]
    /\ wait \in [Downloads -> BOOLEAN]
    /\ burned \in [Downloads -> BOOLEAN]
    /\ wk \in [Downloads -> {"none", "import", "import_rej", "failed", "failed_bl", "failed_st"}]
    /\ res \in [Downloads -> ResType]
    /\ pend \in [Downloads -> {"none", "terminal", "blocked"}]
    /\ sw \in [Downloads -> {"none", "bl", "st"}]
    /\ ngAtt \in [Downloads -> 0..Cap]
    /\ ngDefer \in [Downloads -> BOOLEAN]
    /\ fAtt \in [Downloads -> 0..Cap]
    /\ fDefer \in [Downloads -> BOOLEAN]
    /\ armed \in [Downloads -> BOOLEAN]
    /\ ngWaited \in [Downloads -> BOOLEAN]
    /\ fWaited \in [Downloads -> BOOLEAN]
    /\ stallFp \in [Downloads -> BOOLEAN]
    /\ selfUp \in [Downloads -> BOOLEAN]
    /\ badRemoval \in [Downloads -> BOOLEAN]
    /\ rejected \in [Downloads -> BOOLEAN]
    /\ acc \in [Downloads -> BOOLEAN]
    /\ crashes \in 0..MaxCrashes

Init ==
    /\ cl = [d \in Downloads |-> "downloading"]
    /\ canRemove = [d \in Downloads |-> "none"]
    /\ seedMet = [d \in Downloads |-> FALSE]
    /\ hist = [d \in Downloads |-> "pending"]
    /\ grab \in [Downloads -> BOOLEAN] /\ \A d \in Downloads \ MayLackGrabRow : grab[d]
    /\ nv \in [Downloads -> BOOLEAN] /\ \A d \in Downloads \ MayNeverVerify : ~nv[d]
    /\ goals \in [Downloads -> BOOLEAN]
    /\ fb \in [Downloads -> BOOLEAN]
    /\ outGone = [d \in Downloads |-> FALSE]
    /\ fault = [d \in Downloads |-> DbCallsCanFail]
    /\ lib = [d \in Downloads |-> {}]
    /\ dur = [d \in Downloads |-> "none"]
    /\ legacy = [d \in Downloads |-> "none"]
    /\ cleanup = [d \in Downloads |-> "none"]
    /\ bl = [d \in Downloads |-> FALSE]
    /\ reopened = [d \in Downloads |-> FALSE]
    /\ dir = [d \in Downloads |-> FALSE]
    /\ st = [d \in Downloads |-> "None"]
    /\ att = [d \in Downloads |-> 0]
    /\ defer = [d \in Downloads |-> FALSE]
    /\ wait = [d \in Downloads |-> FALSE]
    /\ burned = [d \in Downloads |-> FALSE]
    /\ wk = [d \in Downloads |-> "none"]
    /\ res = [d \in Downloads |-> NoRes]
    /\ pend = [d \in Downloads |-> "none"]
    /\ sw = [d \in Downloads |-> "none"]
    /\ ngAtt = [d \in Downloads |-> 0]
    /\ ngDefer = [d \in Downloads |-> FALSE]
    /\ fAtt = [d \in Downloads |-> 0]
    /\ fDefer = [d \in Downloads |-> FALSE]
    /\ armed = [d \in Downloads |-> FALSE]
    /\ ngWaited = [d \in Downloads |-> FALSE]
    /\ fWaited = [d \in Downloads |-> FALSE]
    /\ stallFp = [d \in Downloads |-> FALSE]
    /\ selfUp = [d \in Downloads |-> FALSE]
    /\ badRemoval = [d \in Downloads |-> FALSE]
    /\ rejected = [d \in Downloads |-> FALSE]
    /\ acc = [d \in Downloads |-> FALSE]
    /\ crashes = 0

Min(a, b) == IF a < b THEN a ELSE b

\* No merged result is waiting for its persist: the poller is free to start
\* another select arm (tracked_commands.rs:2053-2274).
PollerFree == \A x \in Downloads : pend[x] = "none"

\* A fault DbCallsCanFail allows. Without FaultsRepeat it is used up by the
\* step that takes it (bounded like MaxCrashes: transient errors stop); with
\* it every retry may fail again, so only the backoffs pace the retries.
Fault(d) == fault[d] /\ fault' = IF FaultsRepeat THEN fault ELSE [fault EXCEPT ![d] = FALSE]

-----------------------------------------------------------------------------
(* Environment: qBittorrent. No fairness on any of these.                  *)

ClientStalls(d) ==
    /\ cl[d] = "downloading" /\ cl' = [cl EXCEPT ![d] = "stalled"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

ClientResumes(d) ==
    /\ cl[d] = "stalled" /\ cl' = [cl EXCEPT ![d] = "downloading"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

ClientCompletes(d) ==
    /\ cl[d] \in {"downloading", "stalled"} /\ cl' = [cl EXCEPT ![d] = "completed"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

ClientFails(d) ==
    /\ cl[d] \in {"downloading", "stalled"} /\ cl' = [cl EXCEPT ![d] = "failed"]
    /\ UNCHANGED <<canRemove, seedMet, hist, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

\* The completed entry shows up in the client's completed listing
\* (app/import/completed_download/lookup.rs:217-270). Fair: see Fairness.
HistoryAppears(d) ==
    /\ cl[d] = "completed" /\ hist[d] = "pending"
    /\ hist' = [hist EXCEPT ![d] = "visible"]
    /\ UNCHANGED <<cl, canRemove, seedMet, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

\* The lookup is Recent, truncated per client (lookup.rs:257, DOWNLOAD_QUEUE_RECENT_COMPLETED_LIMIT).
HistoryRollsOut(d) ==
    /\ HistoryCanRollOut /\ hist[d] = "visible"
    /\ hist' = [hist EXCEPT ![d] = "rolled"]
    /\ UNCHANGED <<cl, canRemove, seedMet, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

ClientDropsJob(d) ==
    /\ ClientCanDropJob /\ cl[d] \in {"completed", "failed"}
    /\ cl' = [cl EXCEPT ![d] = "gone"] /\ hist' = [hist EXCEPT ![d] = "rolled"]
    /\ UNCHANGED <<canRemove, seedMet, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

\* The job's folder goes with the job, later, or never (it may be kept). Only
\* ReleaseBlocked reads it, and only for a job the client no longer lists, so
\* a folder removed under a listed job is not shown. A pass still running then
\* may import in the model, which the code cannot: more behaviours, not fewer.
FilesRemoved(d) ==
    /\ cl[d] = "gone" /\ ~outGone[d]
    /\ outGone' = [outGone EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<cl, canRemove, seedMet, hist, grab, nv, goals, fb, fault, dbv, mem, aux>>

\* seeding.can_remove after the trust floor (crates/scryer-plugins/src/seeding_trust.rs:83-97).
\* It reports the client's own share limit, which can be lower than the
\* profile goal (ClientLimitBeforeGoal).
CanRemoveChanges(d) ==
    /\ cl[d] /= "gone"
    /\ \E v \in {"none", "false", "true"} \ {canRemove[d]} :
          /\ (v = "true" /\ goals[d] /\ ~seedMet[d]) => ClientLimitBeforeGoal
          /\ canRemove' = [canRemove EXCEPT ![d] = v]
    /\ UNCHANGED <<cl, seedMet, hist, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

\* The persisted goal is met by ratio or seed time (seeding_gate.rs:575-608);
\* an explicit zero ratio is met at once (:582-584). A job in the client's
\* error state transfers nothing and has no completed_at, so it does not
\* move towards the goal.
SeedGoalMet(d) ==
    /\ cl[d] \in {"downloading", "stalled", "completed"} /\ ~seedMet[d]
    /\ seedMet' = [seedMet EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<cl, canRemove, hist, grab, nv, goals, fb, outGone, fault, dbv, mem, aux>>

\* A fresh grab writes its row after the client accepted the job.
GrabRowAppears(d) ==
    /\ ~grab[d] /\ grab' = [grab EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<cl, canRemove, seedMet, hist, nv, goals, fb, outGone, fault, dbv, mem, aux>>

-----------------------------------------------------------------------------
(* Poller: phase 1 of process_tracked_download_snapshot, one row each.     *)

\* First sighting of a listed job with no cache row: build_new_tracked_download
\* (app/integration/tracked_downloads.rs:992-1034, no no-grab memory :1028) ->
\* reconstruct_state (:1966-2118). Adopted from download_identity_states:
\* settled, FailedPending, ImportBlocked; else the legacy submission state if
\* settled or ImportBlocked; else Downloading. Flags from the durable reason.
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
    /\ ngAtt' = [ngAtt EXCEPT ![d] = 0]
    /\ ngDefer' = [ngDefer EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<env, dbv, att, defer, wait, wk, res, pend, sw, fAtt, fDefer, armed, ngWaited, fWaited, stallFp,
                   selfUp, badRemoval, rejected, acc, crashes>>

\* failed_download_handler::check -> check_at (app/import/failed_download.rs:16-58),
\* run at tracked_commands.rs:1227 before the completed check. It reads the
\* origin marker and the no-grab memory (fork P51 F1), never the grab row.
\* Client job failed: FailedPending unless the no-grab answer's window is
\* open (:48-52, a stutter: only the not-grabbed warning). Client job not
\* failed: the memory is dropped (:34-42), except on a completed job whose
\* answer came from the import gate (F1b), which the completed check reads.
FailedCheck(d) ==
    /\ PollerFree
    /\ st[d] \in {"Downloading", "ImportPending", "ImportBlocked"}
    /\ \/ /\ cl[d] = "failed" /\ ~ngDefer[d]
          /\ st' = [st EXCEPT ![d] = "FailedPending"]
          /\ UNCHANGED <<ngAtt, ngDefer>>
       \/ /\ cl[d] \in {"downloading", "stalled", "completed"}
          /\ ~(burned[d] /\ cl[d] = "completed")
          /\ ngAtt[d] > 0
          /\ ngAtt' = [ngAtt EXCEPT ![d] = 0]
          /\ ngDefer' = [ngDefer EXCEPT ![d] = FALSE]
          /\ UNCHANGED st
    /\ UNCHANGED <<env, dbv, att, defer, wait, burned, wk, res, pend, sw, fAtt, fDefer, armed, ngWaited, fWaited,
                   stallFp, selfUp, badRemoval, rejected, acc, crashes>>

\* check_with_lookup (app/import/completed_download/check.rs:13-346), run at
\* tracked_commands.rs:1229. A post-import ImportBlocked never re-opens
\* (:47-68; after a restart the AfterImport marker keeps it shut), so the
\* guard leaves ImportBlocked out. Settled durable state is adopted (:93-108);
\* no history entry in the Recent lookup -> waiting (:110-119, :409-428);
\* otherwise ImportPending (:342-345). A waiting row is re-checked on every
\* tick (:23-36); while the entry is missing that re-check leaves it as it
\* was (a stutter). The MissingCompletedHistoryIdentity block (:119-127) is
\* unreachable here: a Scryer-origin torrent id is a 40/64-hex info hash, so
\* the miss is always retryable (:431-456). Memory is poller-owned, so the DB
\* reads in between cannot see a different live row. Fork P51 F1b: while the
\* no-grab answer's window is open no new import pass is queued (:37-42),
\* after a waiting row was already put back to Downloading (:34-36).
CompletedCheck(d) ==
    /\ PollerFree /\ cl[d] = "completed"
    /\ \/ st[d] = "Downloading"
       \/ st[d] = "ImportPending" /\ wait[d]
    /\ \/ /\ ngDefer[d] /\ st[d] = "ImportPending"
          /\ st' = [st EXCEPT ![d] = "Downloading"]
          /\ UNCHANGED wait
       \/ /\ ~ngDefer[d] /\ dur[d] \in {"imported", "imported_seeding"}   \* is_import_settled (check.rs:93-108)
          /\ st' = [st EXCEPT ![d] = IF dur[d] = "imported" THEN "Imported" ELSE "ImportedSeeding"]
          /\ wait' = [wait EXCEPT ![d] = FALSE]
       \/ /\ ~ngDefer[d] /\ dur[d] \notin {"imported", "imported_seeding"}
          /\ st' = [st EXCEPT ![d] = "ImportPending"]
          /\ wait' = [wait EXCEPT ![d] = (hist[d] /= "visible")]
    /\ UNCHANGED <<env, dbv, att, defer, burned, wk, res, pend, sw, ngAtt, ngDefer, fAtt, fDefer, aux>>

\* fail_stalled_torrents_for_client (tracked_downloads.rs:1295-1366, fork P3),
\* called at tracked_commands.rs:1271. It fires only after the configured
\* stall timeout (default 360 min, settings/keys.rs:39), and the clock restarts
\* when it fires (:1378). The outage guard (two or more eligible torrents
\* with none growing, :1342-1354) can hold it off for ever, so it has no
\* fairness.
StallTimeout(d) ==
    /\ PollerFree /\ st[d] = "Downloading" /\ cl[d] = "stalled"
    /\ st' = [st EXCEPT ![d] = "FailedPending"]
    /\ burned' = [burned EXCEPT ![d] = FALSE]
    /\ stallFp' = [stallFp EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<env, dbv, att, defer, wait, wk, res, pend, sw, ngAtt, ngDefer, fAtt, fDefer, armed, ngWaited,
                   fWaited, selfUp, badRemoval, rejected, acc, crashes>>

\* update_trackable + record_missing_client_download (tracked_downloads.rs:1441,
\* tracked_commands.rs:1578-1788). ImportPending, Importing, ImportBlocked and
\* FailedPending of a Scryer grab are preserved, never pruned
\* (should_preserve_tracked_download, tracked_downloads.rs:1419-1438).
MarkMissing(d) ==
    /\ PollerFree /\ st[d] = "Downloading" /\ cl[d] = "gone"
    /\ st' = [st EXCEPT ![d] = "Missing"]
    /\ UNCHANGED <<env, dbv, att, defer, wait, burned, wk, res, pend, sw, ngAtt, ngDefer, fAtt, fDefer, aux>>

\* Fork P112 (upstream e724c5b05, 5c3f94d95):
\* release_import_blocked_downloads_gone_from_client (tracked_commands.rs), run
\* on every full listing after MarkMissing's pass. It reads the STORED rows
\* (list_import_blocked_submissions, needs a submission row), so it also
\* covers a download with no cache row after a restart; a cached row in
\* another state is left alone. The client answered in full without the job
\* and its folder is gone: record_missing_client_download writes `missing` and
\* reopens the Grabbed scopes in one transaction
\* (transition_client_presence, release_import_blocked). `missing` is read
\* like no state by every action here, so `dur` goes back to "none". A folder
\* still there is looked at again after six hours, untimed here: fairness.
\* The folder is the one an import request recorded (`dir`) or the one the
\* cached row learned from its completed check, which the model does not track:
\* a cached row may always be released, a stored one only with `dir`.
\* (MarkMissing reopens the scope the same way; `reopened` does not show it.)
ReleaseBlocked(d) ==
    /\ PollerFree /\ dur[d] = "import_blocked" /\ grab[d]
    /\ st[d] \in {"ImportBlocked", "None"}
    /\ dir[d] \/ st[d] = "ImportBlocked"
    /\ cl[d] = "gone" /\ outGone[d]
    /\ dur' = [dur EXCEPT ![d] = "none"]
    /\ reopened' = [reopened EXCEPT ![d] = TRUE]
    /\ st' = [st EXCEPT ![d] = IF st[d] = "None" THEN "None" ELSE "Missing"]
    /\ UNCHANGED <<env, lib, dir, legacy, cleanup, bl, att, defer, wait, burned, wk, res, pend, sw, ngAtt, ngDefer,
                   fAtt, fDefer, aux>>

\* Phase 2 dispatch, one synchronous step per row:
\* prepare_tracked_download_background_work_dispatch (tracked_commands.rs:3253-3280;
\* fork P56: an automatic FailedPending waits out the failure-retry window, :3269-3275),
\* in-flight check (:3556-3560), mark_importing (app/import/completed_download/execute.rs:12-19),
\* tracked_work_in_flight.insert (:3719), spawn (:3751). AllTrackable dispatch
\* does not require a history match (tracked_commands.rs:1351-1364, :3304-3320).
Dispatch(d) ==
    /\ PollerFree /\ wk[d] = "none"
    /\ \/ /\ st[d] = "ImportPending" /\ ~wait[d] /\ ~defer[d]
          /\ st' = [st EXCEPT ![d] = "Importing"]
          /\ wk' = [wk EXCEPT ![d] = "import"]
          /\ armed' = [armed EXCEPT ![d] = FALSE]
       \/ /\ st[d] = "FailedPending" /\ ~fDefer[d]
          /\ wk' = [wk EXCEPT ![d] = "failed"]
          /\ UNCHANGED <<st, armed>>
    /\ UNCHANGED <<env, dbv, att, defer, wait, burned, res, pend, sw, ngAtt, ngDefer, fAtt, fDefer, ngWaited,
                   fWaited, stallFp, selfUp, badRemoval, rejected, acc, crashes>>

\* Wall clock passes next_retry_at (import_retry_deferred, tracked_downloads.rs:340-348).
Clock(d) ==
    /\ defer[d] /\ defer' = [defer EXCEPT ![d] = FALSE]
    /\ UNCHANGED <<env, dbv, st, att, wait, burned, wk, res, pend, sw, ngAtt, ngDefer, fAtt, fDefer, aux>>

\* Wall clock passes the no-grab answer's next_retry_at
\* (no_grab_recheck_deferred, failed_download.rs:258-266; fork P51 F1).
NgClock(d) ==
    /\ ngDefer[d] /\ ngDefer' = [ngDefer EXCEPT ![d] = FALSE]
    /\ ngWaited' = [ngWaited EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<env, dbv, st, att, defer, wait, burned, wk, res, pend, sw, ngAtt, fAtt, fDefer, armed, fWaited,
                   stallFp, selfUp, badRemoval, rejected, acc, crashes>>

\* Wall clock passes the failure retry's next_retry_at (failure_retry_deferred,
\* tracked_downloads.rs:566-575; fork P56).
FClock(d) ==
    /\ fDefer[d] /\ fDefer' = [fDefer EXCEPT ![d] = FALSE]
    /\ fWaited' = [fWaited EXCEPT ![d] = TRUE]
    /\ UNCHANGED <<env, dbv, st, att, defer, wait, burned, wk, res, pend, sw, ngAtt, ngDefer, fAtt, armed, ngWaited,
                   stallFp, selfUp, badRemoval, rejected, acc, crashes>>


-----------------------------------------------------------------------------
(* Import worker: one pass on the clone, execute.rs:87-277. The pipeline   *)
(* commits library files and artifact rows in its own transactions while   *)
(* the poller runs on; the live row stays Importing until Merge.           *)

\* The clone's fields after the pass. `a` = attempts, `dfr` = a window is open.
R(s, a, dfr, b) == [st |-> s, att |-> a, defer |-> dfr, armed |-> dfr, burned |-> b, ng |-> "keep"]
WithNg(r, g) == [r EXCEPT !.ng = g]

\* schedule_import_execution_retry (tracked_downloads.rs:353-375): attempts+1
\* (saturating; the delay stops growing at Cap), ImportPending, window open.
Retry(d, a) == R("ImportPending", Min(a + 1, Cap), TRUE, burned[d])

\* verify_import_with_mode -> is_success (verification.rs:172-195): Proven
\* (every expected unit is in the library) or Fallback (accepted without that
\* proof). `nv` = this payload never verifies.
Verified(d, l) == ~nv[d] /\ (l = Units \/ fb[d])

\* The pass's import outcome: library units after it, the clone's result.
\* `acc` is set from the verification itself, never from the result, so a
\* result that claims Imported without it shows up in NoEarlyRemoval.
Pass(d, l, r, up) ==
    /\ lib' = [lib EXCEPT ![d] = l]
    /\ res' = [res EXCEPT ![d] = r]
    /\ acc' = [acc EXCEPT ![d] = acc[d] \/ Verified(d, l)]
    /\ selfUp' = [selfUp EXCEPT ![d] = selfUp[d] \/ up]
    /\ UNCHANGED <<bl, wk, rejected>>

WorkerImport(d) ==
    /\ wk[d] = "import" /\ res[d].st = "none"
    /\ \/ \* The execution backoff: a retryable result or pipeline Err
          \* (result_state.rs:698-725; execute.rs:258-275); a transient error
          \* before the pass (origin resolution execute.rs:124-145, submission
          \* still persisting :147-166, artifact evidence :178-190, :207-217,
          \* ownership read tracked_commands.rs:3800-3816; fork P51 F4 turned the
          \* first two and the last from a bare ImportPending into this); and a
          \* lookup miss whose per-job client read errs (execute.rs:411-426). Fork
          \* P56 marks the pre-import ones before_import
          \* (schedule_pre_import_retry, tracked_downloads.rs:380-391): same window,
          \* read only by tracked_download_import_is_under_way for foreign rows.
          /\ res' = [res EXCEPT ![d] = Retry(d, att[d])]
          /\ UNCHANGED <<lib, dir, selfUp, rejected, acc, bl, wk, fault>>
       \/ \* Lookup miss (fork P51 F4, resolve_completed_download_for_import,
          \* execute.rs:368-428): not in the drain's Recent lookup, so the worker
          \* asks the client for this one job (resolve_manual_import_source,
          \* download_clients.rs:241-309). Not listed any more, or not admitted
          \* without a grab row (runtime.rs:1368-1395): NotEligible ->
          \* ImportBlocked with the backoff cleared (execute.rs:403-410; the
          \* no-lookup branch :439-452 does the same since fork P56). Still
          \* listed and admitted: the pass below runs.
          /\ hist[d] /= "visible" /\ (cl[d] /= "completed" \/ ~grab[d])
          /\ res' = [res EXCEPT ![d] = R("ImportBlocked", 0, FALSE, burned[d])]
          /\ UNCHANGED <<lib, dir, selfUp, rejected, acc, bl, wk, fault>>
       \/ /\ hist[d] = "visible" \/ cl[d] = "completed"
          /\ dir' = [dir EXCEPT ![d] = TRUE]   \* the import request names the folder (poller.rs:606)
          /\ \/ \* Imported new units: a new source-and-unit pair clears the
                \* backoff (result_state.rs:465-472, execute.rs:509-517).
                \* Verified -> Imported (:501-507); else
                \* schedule_partial_import_retry (:510-513, :226-233).
                /\ \E s \in (SUBSET (Units \ lib[d])) \ {{}} :
                      Pass(d, lib[d] \cup s,
                           IF Verified(d, lib[d] \cup s) THEN R("Imported", 0, FALSE, burned[d])
                           ELSE Retry(d, 0), FALSE)
                /\ UNCHANGED fault
             \/ \* Nothing new: every unit it reaches is already in the library.
                \* At the SAME destination check_not_already_imported refuses the
                \* identical file (app/import/checks.rs:228-262, series_movie.rs:1611-1672).
                \* At ANOTHER destination admitted as an upgrade
                \* (RepeatUpgradeCanHappen) the identical-incumbent guard
                \* (058bf2c86: upgrade.rs:145-181; wanted.rs:699-731,
                \* series_movie.rs:2255-2292, :3110-3145) refuses it the same way:
                \* Skipped, already_imported, nothing recycled or written.
                \* Verified -> Imported; unverified falls through to ImportBlocked,
                \* not retryable (result_state.rs:727-746, results.rs:2989-3020).
                /\ lib[d] /= {}
                /\ Pass(d, lib[d],
                        IF Verified(d, lib[d]) THEN R("Imported", 0, FALSE, burned[d])
                        ELSE R("ImportBlocked", 0, FALSE, burned[d]), FALSE)
                /\ UNCHANGED fault
             \/ \* A fault: the guard's sampled read of either file errs. Fork P56
                \* F2r: the error is returned (upgrade.rs:161-188; only an incumbent
                \* gone from disk is "no match", :176-178), the library file is held,
                \* and the `?` at wanted.rs:703-708, series_movie.rs:2260-2265,
                \* :3113-3118 fails the pass (a series episode's Err is one failed
                \* file, series.rs:247-256): the execution backoff (execute.rs:258-275).
                \* Nothing recycled or written.
                /\ RepeatUpgradeCanHappen /\ lib[d] /= {} /\ Fault(d)
                /\ res' = [res EXCEPT ![d] = Retry(d, att[d])]
                /\ UNCHANGED <<lib, selfUp, rejected, acc, bl, wk>>
             \/ \* Non-retryable Failed/Skipped: ImportBlocked (result_state.rs:727-746);
                \* also a panicked import worker (tracked_commands.rs:3950-3959).
                /\ res' = [res EXCEPT ![d] = R("ImportBlocked", 0, FALSE, burned[d])]
                /\ UNCHANGED <<lib, selfUp, rejected, acc, bl, wk, fault>>
             \/ \* UnwantedExecutables of a Scryer grab: FailedPending, burned
                \* (result_state.rs:611-640).
                /\ lib[d] = {}
                /\ res' = [res EXCEPT ![d] = R("FailedPending", 0, FALSE, TRUE)]
                /\ rejected' = [rejected EXCEPT ![d] = TRUE]
                /\ UNCHANGED <<lib, selfUp, acc, bl, wk, fault>>
             \/ \* The post-download gate rejects the release (Rejected,
                \* release_burned, series_movie.rs:2027-2072). Inside the pass,
                \* finalize_import_rejection (post_download_gate.rs:2460-2572) first
                \* writes the blocklist (blocklist_release_for_download :2166-2215,
                \* called at :2486), then the reopen below. Fork P56 F7r: a write
                \* error returns before the attempt, the reopen and the event
                \* (:2211-2213, :2486 `?`); the pass errs (series_movie.rs:2038,
                \* :2975 `?`) into the execution backoff (execute.rs:258-275), and
                \* the retried pass rejects again. `rejected` is left as it was
                \* (stricter for NoEarlyRemoval; the retry sets it).
                /\ \/ /\ bl' = [bl EXCEPT ![d] = TRUE]
                      /\ rejected' = [rejected EXCEPT ![d] = TRUE]
                      /\ wk' = [wk EXCEPT ![d] = "import_rej"]
                      /\ UNCHANGED <<res, fault>>
                   \/ /\ Fault(d)
                      /\ res' = [res EXCEPT ![d] = Retry(d, att[d])]
                      /\ UNCHANGED <<bl, rejected, wk>>
                /\ UNCHANGED <<lib, selfUp, acc>>
    /\ UNCHANGED <<world, legacy, dur, cleanup, reopened, st, att, defer, wait, burned, pend, sw,
                   ngAtt, ngDefer, fAtt, fDefer, armed, ngWaited, fWaited, stallFp, badRemoval, crashes>>

\* A later await of the same pass: reset_scopes_for_retry reopens the refused
\* scopes (post_download_gate.rs:2512-2546 -> :2595, held only while
\* `scope_still_held_by` (:2767) says the download still owns it, P66); then the result is Failed
\* with burned_by_import_gate set, directly, with no failure worker
\* (result_state.rs:517-609).
WorkerRejectFinish(d) ==
    /\ wk[d] = "import_rej"
    /\ reopened' = [reopened EXCEPT ![d] = TRUE]
    /\ res' = [res EXCEPT ![d] = R("Failed", 0, FALSE, TRUE)]
    /\ wk' = [wk EXCEPT ![d] = "import"]
    /\ UNCHANGED <<env, lib, dir, dur, legacy, cleanup, bl, st, att, defer, wait, burned, pend, sw,
                   ngAtt, ngDefer, fAtt, fDefer, aux>>

-----------------------------------------------------------------------------
(* Failure handling: process_failed (app/import/failed_download.rs:64-206) *)
(* -> process_download_failure_with_cleanup_intent                        *)
(* (app/acquisition/workflow/client_snapshot.rs:1491-1889), run by the     *)
(* poller's Failed worker or by the acquisition sweep. Both take the       *)
(* in-process download_failure_guards lock (:1598-1609) from before the    *)
(* blocklist check to the end, so they exclude each other in that span.    *)
(* Fork P56 F5r: the pass writes blocklist, then the Failed state, then    *)
(* the reopen, three awaits (:1798-1820, :1850-1866, :1868-1887).          *)

\* Step 1.
\* - No grab row (failed_download.rs:71-92, fork P51 F1 = upstream 3d1424feb):
\*   remember the answer (attempts + 1, a window on the execution-retry
\*   ladder), the not-grabbed warning, back to Downloading, nothing persisted.
\* - The grab lookup errs (:93-105, fork P51 F1), or (grab row found, which
\*   clears the memory, :70) the submission read errs (client_snapshot.rs:1530-1542)
\*   or the blocklist write errs (:1798-1820, :279-330; fork P51 F7):
\*   RecordingFailed, nothing written, the row stays FailedPending
\*   (failed_download.rs:170-175); fork P56: the next pass waits on the
\*   failure-retry ladder (Merge).
\* - Already blocklisted: AlreadyHandled before the Failed write and the reopen
\*   (client_snapshot.rs:1611-1667) only once the scope is no longer Grabbed on
\*   this release (failed_release_scope_still_grabbed :1894-1940, read fresh;
\*   fork P51 F5). Still Grabbed (a restart cut the earlier pass before its
\*   reopen): the pass finishes, recording skipped.
\* - Otherwise the blocklist write (record_failed_release_outcome :1798-1820 -> :260-382).
\* - A panicked failure worker: fork P56 F7r keeps the row FailedPending (no
\*   blocklist was confirmed) with only the state changed, on the failure-retry
\*   ladder (tracked_commands.rs:3960-3967, :3972-3980).
WorkerFailStart(d) ==
    /\ wk[d] = "failed" /\ res[d].st = "none" /\ sw[d] = "none"
    /\ \/ /\ ~grab[d]
          /\ res' = [res EXCEPT ![d] = WithNg(R("Downloading", att[d], defer[d], burned[d]), "set")]
          /\ UNCHANGED <<bl, wk, fault>>
       \/ /\ Fault(d)
          /\ res' = [res EXCEPT ![d] =
                WithNg(R("FailedPending", att[d], defer[d], burned[d]), IF grab[d] THEN "clear" ELSE "keep")]
          /\ UNCHANGED <<bl, wk>>
       \/ /\ grab[d] /\ bl[d] /\ reopened[d]
          /\ res' = [res EXCEPT ![d] = WithNg(R("Failed", att[d], defer[d], burned[d]), "clear")]
          /\ UNCHANGED <<bl, wk, fault>>
       \/ /\ grab[d] /\ bl[d] /\ ~reopened[d]
          /\ wk' = [wk EXCEPT ![d] = "failed_bl"]
          /\ UNCHANGED <<bl, res, fault>>
       \/ /\ grab[d] /\ ~bl[d]
          /\ bl' = [bl EXCEPT ![d] = TRUE]
          /\ wk' = [wk EXCEPT ![d] = "failed_bl"]
          /\ UNCHANGED <<res, fault>>
       \/ /\ Fault(d)    \* worker panic: the clone is not merged, the live row stays FailedPending
          /\ res' = [res EXCEPT ![d] = R("FailedPending", att[d], defer[d], burned[d])]
          /\ UNCHANGED <<bl, wk>>
    /\ UNCHANGED <<world, lib, dir, dur, legacy, cleanup, reopened, st, att, defer, wait, burned, pend, sw,
                   ngAtt, ngDefer, fAtt, fDefer, aux>>

\* Step 2, a later await: update_tracked_state 'failed' (:1826-1842), whose
\* transaction enqueues the durable cleanup (wf/stores/download_submission_store.rs:2554-2604).
\* Fork P56 F5r moved it before the reopen.
WorkerFailRecord(d) ==
    /\ wk[d] = "failed_bl"
    /\ legacy' = [legacy EXCEPT ![d] = "failed"]
    /\ cleanup' = [cleanup EXCEPT ![d] = "failed"]
    /\ wk' = [wk EXCEPT ![d] = "failed_st"]
    /\ UNCHANGED <<env, lib, dir, dur, bl, reopened, st, att, defer, wait, burned, res, pend, sw, ngAtt, ngDefer,
                   fAtt, fDefer, aux>>

\* Step 3, a later await: reopen the wanted scope (:1844-1863). All of this
\* commits BEFORE the result reaches the poller.
WorkerFailFinish(d) ==
    /\ wk[d] = "failed_st"
    /\ reopened' = [reopened EXCEPT ![d] = TRUE]
    /\ res' = [res EXCEPT ![d] = WithNg(R("Failed", att[d], defer[d], burned[d]), "clear")]
    /\ wk' = [wk EXCEPT ![d] = "failed"]
    /\ UNCHANGED <<env, lib, dir, dur, legacy, cleanup, bl, st, att, defer, wait, burned, pend, sw, ngAtt, ngDefer,
                   fAtt, fDefer, aux>>

\* The acquisition loop's sweep check_grabbed_for_failures
\* (client_snapshot.rs:873-1057, every cycle from task_runner.rs:385), outside
\* the poller: a wanted item still 'grabbed' whose submission the client lists
\* as failed goes through the same handler with wanted_item = Some
\* (:1036-1051). It needs no tracker row. Already blocklisted with the scope
\* still Grabbed: the pass finishes without a write (fork P51 F5). A read or
\* blocklist write error: RecordingFailed, nothing written, the scope stays
\* Grabbed (fork P51 F7); the next acquisition cycle retries.
AcqSweepStart(d) ==
    /\ cl[d] = "failed" /\ grab[d] /\ ~reopened[d]
    /\ sw[d] = "none" /\ wk[d] \notin {"failed_bl", "failed_st"}
    /\ \/ /\ bl' = [bl EXCEPT ![d] = TRUE]
          /\ sw' = [sw EXCEPT ![d] = "bl"]
          /\ UNCHANGED fault
       \/ /\ ~bl[d] /\ Fault(d)
          /\ UNCHANGED <<bl, sw>>
    /\ UNCHANGED <<world, lib, dir, dur, legacy, cleanup, reopened, st, att, defer, wait, burned, wk, res, pend,
                   ngAtt, ngDefer, fAtt, fDefer, aux>>

AcqSweepRecord(d) ==
    /\ sw[d] = "bl"
    /\ legacy' = [legacy EXCEPT ![d] = "failed"]
    /\ cleanup' = [cleanup EXCEPT ![d] = "failed"]
    /\ sw' = [sw EXCEPT ![d] = "st"]
    /\ UNCHANGED <<env, lib, dir, dur, bl, reopened, st, att, defer, wait, burned, wk, res, pend, ngAtt, ngDefer,
                   fAtt, fDefer, aux>>

AcqSweepFinish(d) ==
    /\ sw[d] = "st"
    /\ reopened' = [reopened EXCEPT ![d] = TRUE]
    /\ sw' = [sw EXCEPT ![d] = "none"]
    /\ UNCHANGED <<env, lib, dir, dur, legacy, cleanup, bl, st, att, defer, wait, burned, wk, res, pend, ngAtt,
                   ngDefer, fAtt, fDefer, aux>>

\* Fork P56 F5r: reopen_scopes_grabbed_on_handled_failures (client_snapshot.rs:1072-1345),
\* first in every check_grabbed_for_failures cycle (:874), so never inside
\* the sweep's own pass; it reads every Grabbed scope (list_grabbed_scopes
\* :1367-1390, P62). A scope still Grabbed on this download id
\* (grabbed_download_id :1443-1455) whose submission's tracked_state is Failed
\* (get_tracked_state_for_download, by canonical id,
\* download_submission_store.rs:2614-2632) and whose release is blocklisted
\* is reopened, under the failure guard and after a fresh scope read
\* (:1239-1267), so not while a failure pass holds the guard. Needs no
\* client listing and no tracker row. Same blocklist key as the pass: both
\* take the submission's source_title, provider id and info hash
\* (preferred_failed_release_title :1452-1464, :1608-1609), so `bl` is one
\* fact. P56 review: or the job is `gone`, its client answered without
\* listing it live, completed or failed (client_snapshot.rs:1176-1187), and
\* it is not held or settled (`dur`, :1196, read from the submission and,
\* since P62, the identity state by canonical id :1098-1109; the model's
\* legacy column has no such values), since a restart between the pass's blocklist write and its
\* Failed write leaves `legacy` unset. The code's completed set is the queue
\* plus recent history, so a usenet job whose completed entry rolled out
\* also reads as gone; a qBittorrent job stays in the queue listing. The
\* model keeps the qBittorrent reading (no `cl = "completed"` disjunct):
\* fewer reopens, so ReSearched stays honest; ReopenAfterFailure (P66) reads
\* this branch as `cl = "gone"`, so it says nothing about that usenet case.
\* Fork P62: or, whatever the client lists and with or without a grab row
\* (the no-row case reads the scope's own grab record, :1111-1156, and the
\* gate's name-only row), the matching blocklist row predates the process
\* (blocklist_row_cut_by_restart :1397-1425, branch :1210-1247). Every pass that
\* writes a row reopens later in the same process (WorkerFailFinish,
\* WorkerRejectFinish, AcqSweepFinish), so in the model `bl /\ ~reopened`
\* with no failure pass in flight is reachable only from Crash, and the
\* code's "row older than process_started_at" is `crashes > 0` here. The
\* gate's retry is not under the guard (`import_rej` is not excluded): the
\* code waits RESTART_RETRY_GRACE (15 min after the restart, :1216-1218) for
\* it, which the untimed model does not show; a double reopen is one
\* `reopened`. A cut manual no-reacquire request releases the scope without
\* a reopen (:1287-1299); operator commands are not modelled (P58's
\* operator-grab reopen, :1196, is outside the modelled population).
\* P62 review: the row must be no older than the grab (one download, one
\* grab here, so every row is) and not an accepted import's row (that writer,
\* ImportAndBlocklist, is not modelled), and a reopen through this branch
\* alone (not Failed, not gone) writes Failed first (:1305-1332): the identity
\* state (`dur`; the upsert enqueues the cleanup row in its transaction,
\* download_submission_store.rs:1478-1570) and, with a grab row only, the
\* submission state (`legacy`, `update_tracked_state`). Taken as one step with the
\* reopen: a crash between them leaves `dur` Failed and `bl`, which this
\* action reopens on its next turn.
AcqReopenHandled(d) ==
    /\ bl[d] /\ ~reopened[d]
    /\ \/ grab[d] /\ legacy[d] = "failed"
       \/ grab[d] /\ cl[d] = "gone" /\ dur[d] \notin {"imported", "imported_seeding", "import_blocked"}
       \/ crashes > 0 /\ dur[d] \notin {"imported", "imported_seeding", "import_blocked"}
    /\ sw[d] = "none" /\ wk[d] \notin {"failed_bl", "failed_st"}
    /\ reopened' = [reopened EXCEPT ![d] = TRUE]
    /\ IF legacy[d] /= "failed" /\ ~(grab[d] /\ cl[d] = "gone")
       THEN /\ dur' = [dur EXCEPT ![d] = "failed"]
            /\ legacy' = [legacy EXCEPT ![d] = IF grab[d] THEN "failed" ELSE legacy[d]]
            /\ cleanup' = [cleanup EXCEPT ![d] = "failed"]
       ELSE UNCHANGED <<dur, legacy, cleanup>>
    /\ UNCHANGED <<env, lib, dir, bl, mem, aux>>

-----------------------------------------------------------------------------
(* Poller: worker result arm, handle_tracked_download_background_work_result *)
(* (tracked_commands.rs:3910-4014).                                         *)

\* in_flight.remove and merge_background_work_state_from
\* (tracked_downloads.rs:295-317, which copies failed_without_grab_recheck,
\* :316). A row stopped meanwhile drops the result (:3937-3945). Terminal ->
\* persist next (:3982-3994); ImportBlocked from an import -> AfterImport
\* marker next (:3995-4007). Fork P56: a Failed worker's result that leaves
\* the row FailedPending schedules the failure retry (attempts + 1 on the
\* import_execution_retry_delay ladder, schedule_failure_retry
\* tracked_downloads.rs:577-590); any other end clears it (:3972-3980).
\* The clone's no-grab memory equals the live one at dispatch
\* (check_at skips Importing and FailedPending rows, failed_download.rs:24-32),
\* so `keep` leaves it, `clear` drops it, `set` is one more no-grab answer.
Merge(d) ==
    /\ PollerFree /\ wk[d] \in {"import", "failed"} /\ res[d].st /= "none"
    /\ wk' = [wk EXCEPT ![d] = "none"]
    /\ res' = [res EXCEPT ![d] = NoRes]
    /\ stallFp' = [stallFp EXCEPT ![d] = FALSE]
    /\ IF st[d] = "None"
       THEN UNCHANGED <<st, att, defer, burned, wait, armed, pend, ngAtt, ngDefer, ngWaited, fAtt, fDefer, fWaited>>
       ELSE /\ st' = [st EXCEPT ![d] = res[d].st]
            /\ IF wk[d] = "failed"
               THEN IF res[d].st = "FailedPending"
                    THEN /\ fAtt' = [fAtt EXCEPT ![d] = Min(fAtt[d] + 1, Cap)]
                         /\ fDefer' = [fDefer EXCEPT ![d] = TRUE]
                         /\ fWaited' = [fWaited EXCEPT ![d] = FALSE]
                    ELSE /\ fAtt' = [fAtt EXCEPT ![d] = 0]
                         /\ fDefer' = [fDefer EXCEPT ![d] = FALSE]
                         /\ fWaited' = [fWaited EXCEPT ![d] = FALSE]
               ELSE UNCHANGED <<fAtt, fDefer, fWaited>>
            /\ att' = [att EXCEPT ![d] = res[d].att]
            /\ defer' = [defer EXCEPT ![d] = res[d].defer]
            /\ armed' = [armed EXCEPT ![d] = res[d].armed]
            /\ burned' = [burned EXCEPT ![d] = res[d].burned]
            /\ wait' = [wait EXCEPT ![d] = IF wk[d] = "import" THEN FALSE ELSE wait[d]]
            /\ ngAtt' = [ngAtt EXCEPT ![d] =
                  CASE res[d].ng = "set"   -> Min(ngAtt[d] + 1, Cap)
                    [] res[d].ng = "clear" -> 0
                    [] OTHER               -> ngAtt[d]]
            /\ ngDefer' = [ngDefer EXCEPT ![d] =
                  CASE res[d].ng = "set"   -> TRUE
                    [] res[d].ng = "clear" -> FALSE
                    [] OTHER               -> ngDefer[d]]
            /\ ngWaited' = [ngWaited EXCEPT ![d] = IF res[d].ng = "set" THEN FALSE ELSE ngWaited[d]]
            /\ pend' = [pend EXCEPT ![d] =
                  IF res[d].st \in {"Imported", "Failed"} THEN "terminal"
                  ELSE IF res[d].st = "ImportBlocked" /\ wk[d] = "import" THEN "blocked"
                  ELSE "none"]
    /\ UNCHANGED <<env, dbv, sw, selfUp, badRemoval, rejected, acc, crashes>>

\* persist_terminal_state_by_download_id (tracked_downloads.rs:1755-1813 ->
\* persist_tracked_download_state_marker :3150): the identity row and the
\* cleanup intent in ONE transaction (download_submission_store.rs:1467-1567,
\* enqueue at :1565). The burned flag becomes reason import_gate_rejected.
\* Then the legacy projection download_submissions.tracked_state
\* (:3203-3212 -> update_tracked_state), a second write taken here as part of
\* the step: 'failed' for a Failed row, which AcqReopenHandled reads. For
\* Imported it is not modelled: only reconstruct_state reads it, after `dur`.
\* A fault: the write errs, the marker writer returns false and the
\* finalize is skipped (tracked_commands.rs:3989-3994).
Persist(d) ==
    /\ pend[d] /= "none"
    /\ \/ /\ pend[d] = "terminal"
          /\ dur' = [dur EXCEPT ![d] =
                IF st[d] = "Imported" THEN "imported"
                ELSE IF burned[d] THEN "failed_gate" ELSE "failed"]
          /\ cleanup' = [cleanup EXCEPT ![d] = IF st[d] = "Imported" THEN "imported" ELSE "failed"]
          /\ legacy' = [legacy EXCEPT ![d] = IF st[d] = "Imported" THEN legacy[d] ELSE "failed"]
          /\ UNCHANGED fault
       \/ /\ pend[d] = "blocked"
          /\ dur' = [dur EXCEPT ![d] = "import_blocked"]
          /\ UNCHANGED <<cleanup, legacy, fault>>
       \/ /\ Fault(d)
          /\ UNCHANGED <<dur, cleanup, legacy>>
    /\ pend' = [pend EXCEPT ![d] = "none"]
    /\ UNCHANGED <<world, lib, dir, bl, reopened, st, att, defer, wait, burned, wk, res, sw,
                   ngAtt, ngDefer, fAtt, fDefer, aux>>

-----------------------------------------------------------------------------
(* Durable cleanup: the claimed attempt (app/import/workflow/completed.rs:910-1240) *)
(* via finalize or the per-tick drain (tracked_commands.rs:4368-4476), then    *)
(* apply_terminal_cleanup_outcome (:4129-4216).                               *)

\* (a) Scryer automatically removes a torrent from qBittorrent only when
\* verification accepted its import, or the import gate rejected the payload,
\* or the client's can_remove verdict (the observation acted on) says it may
\* go (D96). Ground truth only: never the tracker, dur or cleanup state.
RemovalAllowed(d) == acc[d] \/ rejected[d] \/ canRemove[d] = "true"

\* stop_tracking_download (tracked_downloads.rs:1610-1620, called at
\* tracked_commands.rs:4211) also drops the failure retry (fork P56, :1612).
StopTracking(d) ==
    /\ fAtt' = [fAtt EXCEPT ![d] = 0]
    /\ fDefer' = [fDefer EXCEPT ![d] = FALSE]
    /\ fWaited' = [fWaited EXCEPT ![d] = FALSE]

CleanupRun(d) ==
    /\ PollerFree
    /\ cleanup[d] \in {"imported", "imported_seeding", "failed"}
    \* claimed path defers unless the persisted state is settled or absent (completed.rs:930-943)
    /\ dur[d] \in {"none", "imported", "imported_seeding", "failed", "failed_gate"}
    /\ LET \* the state comes from the cleanup row (completed.rs:973); the failure
           \* origin from the durable reason (completed.rs:759-806)
           gateOrigin == dur[d] = "failed_gate"
           \* D96 (app/import/workflow/results.rs:625-631)
           d96Holds == cleanup[d] = "failed" /\ ~gateOrigin /\ canRemove[d] /= "true"
           \* seeding gate, results.rs:634-724 -> seeding_gate.rs:515-569: the
           \* profile goal decides alone; without goals, can_remove decides
           released == IF goals[d] THEN seedMet[d] ELSE canRemove[d] = "true"
       IN \/ \* entry already absent: settles complete, stop tracking (completed.rs:1007-1105)
             /\ cl[d] = "gone"
             /\ cleanup' = [cleanup EXCEPT ![d] = "done"]
             /\ st' = [st EXCEPT ![d] = "None"]
             /\ StopTracking(d)
             /\ UNCHANGED <<cl, hist, dur, badRemoval>>
          \/ \* gate releases: delete_terminal_download_entry (results.rs:1031-1039, :1257)
             /\ cl[d] /= "gone" /\ ~d96Holds /\ released
             /\ cl' = [cl EXCEPT ![d] = "gone"]
             /\ hist' = [hist EXCEPT ![d] = "rolled"]
             /\ cleanup' = [cleanup EXCEPT ![d] = "done"]
             /\ st' = [st EXCEPT ![d] = "None"]
             /\ StopTracking(d)
             /\ badRemoval' = [badRemoval EXCEPT ![d] = badRemoval[d] \/ ~RemovalAllowed(d)]
             /\ UNCHANGED dur
          \/ \* HeldForSeeding: an imported row is parked in ImportedSeeding and
             \* persisted (park_tracked_download_in_imported_seeding,
             \* tracked_commands.rs:4159-4167 -> :4320-4351), which re-enqueues the
             \* cleanup as imported_seeding (download_cleanup.rs:113-143). Every
             \* Failed row stays Failed with a status message and nothing written
             \* (fork P51 F6, :4113-4132), so D96 keeps gating it. The park writes
             \* whatever live row sits under the id, even one in flight.
             /\ cl[d] /= "gone" /\ ~d96Holds /\ ~released
             /\ cleanup[d] = "imported"
             /\ st' = [st EXCEPT ![d] = "ImportedSeeding"]
             /\ dur' = [dur EXCEPT ![d] = "imported_seeding"]
             /\ cleanup' = [cleanup EXCEPT ![d] = "imported_seeding"]
             /\ UNCHANGED <<cl, hist, badRemoval, fAtt, fDefer, fWaited>>
       \* D96 RetryableFailure, a held Failed row and an already parked row
       \* change nothing: not a step.
    /\ UNCHANGED <<canRemove, seedMet, grab, nv, goals, fb, outGone, fault, lib, dir, legacy, bl, reopened, att, defer,
                   wait, burned, wk, res, pend, sw, ngAtt, ngDefer, armed, ngWaited, stallFp, selfUp,
                   rejected, acc, crashes>>

-----------------------------------------------------------------------------
(* Process restart: every memory variable back to its initial value,       *)
(* every persisted one kept (TrackedDownloadRuntimeState::new,             *)
(* tracked_commands.rs:131-142, :2035). Spawned workers, the sweep and the *)
(* in-process failure lock die with it, and so do the no-grab memory      *)
(* (runtime-only, tracked_downloads.rs:170-176) and the failure retry      *)
(* (TrackedDownloadService.failure_retry, :549-552, fork P56).             *)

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
    /\ sw' = [d \in Downloads |-> "none"]
    /\ ngAtt' = [d \in Downloads |-> 0]
    /\ ngDefer' = [d \in Downloads |-> FALSE]
    /\ fAtt' = [d \in Downloads |-> 0]
    /\ fDefer' = [d \in Downloads |-> FALSE]
    /\ armed' = [d \in Downloads |-> FALSE]
    /\ ngWaited' = [d \in Downloads |-> FALSE]
    /\ fWaited' = [d \in Downloads |-> FALSE]
    /\ stallFp' = [d \in Downloads |-> FALSE]
    /\ UNCHANGED <<env, dbv, selfUp, badRemoval, rejected, acc>>

-----------------------------------------------------------------------------

EnvNext(d) ==
    \/ ClientStalls(d) \/ ClientResumes(d) \/ ClientCompletes(d) \/ ClientFails(d)
    \/ HistoryAppears(d) \/ HistoryRollsOut(d) \/ ClientDropsJob(d) \/ FilesRemoved(d)
    \/ CanRemoveChanges(d) \/ SeedGoalMet(d) \/ GrabRowAppears(d)

AppNext(d) ==
    \/ TrackNew(d) \/ FailedCheck(d) \/ CompletedCheck(d) \/ StallTimeout(d)
    \/ MarkMissing(d) \/ ReleaseBlocked(d) \/ Dispatch(d) \/ Clock(d) \/ NgClock(d) \/ FClock(d)
    \/ WorkerImport(d) \/ WorkerRejectFinish(d)
    \/ WorkerFailStart(d) \/ WorkerFailRecord(d) \/ WorkerFailFinish(d)
    \/ AcqSweepStart(d) \/ AcqSweepRecord(d) \/ AcqSweepFinish(d) \/ AcqReopenHandled(d)
    \/ Merge(d) \/ Persist(d) \/ CleanupRun(d)

Next == Crash \/ \E d \in Downloads : EnvNext(d) \/ AppNext(d)

\* Weak fairness on Scryer's own steps, one conjunct per download so one
\* download cannot starve another; not on StallTimeout, whose outage guard can
\* hold it off for ever. On the environment only: the client's completed
\* entry eventually shows up in its history listing. None on any client
\* failure, stall, removal, can_remove or seed goal. Transient errors stop
\* unless FaultsRepeat: without it DbCallsCanFail allows ONE fault per
\* behaviour (`fault`); with it a fair step may take its fault branch every
\* time, and only the backoffs pace it (an import error takes the execution
\* backoff, an unconfirmed failure pass the failure-retry ladder).
Fairness ==
    \A d \in Downloads :
        /\ WF_vars(TrackNew(d)) /\ WF_vars(FailedCheck(d)) /\ WF_vars(CompletedCheck(d))
        /\ WF_vars(MarkMissing(d)) /\ WF_vars(ReleaseBlocked(d)) /\ WF_vars(Dispatch(d)) /\ WF_vars(Clock(d))
        /\ WF_vars(NgClock(d)) /\ WF_vars(FClock(d))
        /\ WF_vars(WorkerImport(d)) /\ WF_vars(WorkerRejectFinish(d))
        /\ WF_vars(WorkerFailStart(d)) /\ WF_vars(WorkerFailRecord(d)) /\ WF_vars(WorkerFailFinish(d))
        /\ WF_vars(AcqSweepStart(d)) /\ WF_vars(AcqSweepRecord(d)) /\ WF_vars(AcqSweepFinish(d))
        /\ WF_vars(AcqReopenHandled(d))
        /\ WF_vars(Merge(d)) /\ WF_vars(Persist(d))
        /\ WF_vars(CleanupRun(d)) /\ WF_vars(HistoryAppears(d))

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* PROPERTIES. All about Scryer's automatic behaviour (operator commands   *)
(* are not modelled).                                                       *)

\* (a) NoEarlyRemoval: see RemovalAllowed above CleanupRun.
NoEarlyRemoval == \A d \in Downloads : ~badRemoval[d]

\* (b) No pass replaces a library file with the same payload as an "upgrade".
NoSelfUpgrade == \A d \in Downloads : ~selfUp[d]

\* (e) Fork P66: a wanted scope is reopened for a re-search only after this
\* download's release is blocklisted AND its end is recorded: the Failed state
\* (the submission's or the identity's), the gate's rejection, or the client
\* no longer listing the job. A reopen without the row lets the search grab the
\* same release again; one while the job is listed and not Failed leaves a job
\* that can still finish and import beside the replacement (the P62 review's
\* Failed write before the sweep's reopen, client_snapshot.rs:1300-1332).
\* Fork P112 property edit: or neither the client nor the disk holds the job
\* any more (ReleaseBlocked, no blocklist row): nothing is left that could
\* import beside the replacement.
ReopenAfterFailure ==
    \A d \in Downloads :
        reopened[d] => \/ /\ bl[d]
                          /\ \/ legacy[d] = "failed" \/ dur[d] \in {"failed", "failed_gate"}
                             \/ rejected[d] \/ cl[d] = "gone"
                       \/ cl[d] = "gone" /\ outGone[d]

\* (c) Every finished download settles: imported, failed+blocklisted, blocked
\* for the operator, or retrying at the 15 min cap. "Settles" = from some
\* point on, always Quiet: no loop that keeps re-running work faster than
\* the cap without progress.
AtCap(d) ==
    /\ st[d] \in {"ImportPending", "Importing"}
    /\ att[d] = Cap
    /\ (st[d] = "ImportPending" => armed[d])

\* The same "at the cap" rule for the no-grab ladder (fork P51 F1/F1b): the
\* no-grab answer is re-asked every 15 min, through FailedPending (F1, a
\* client-failed job) or an import pass that ends at the gate again (F1b, a
\* completed job; the memory survives there only for an import-gate row,
\* FailedCheck). Quiet only while each turn waits out the window: Downloading
\* while the window is open or after it elapsed, the rest of the turn only
\* after it elapsed (`ngWaited`, set by NgClock, cleared by the next no-grab
\* answer). So a turn that skips the window (a check that ignores it) is not
\* settled. An import-only loop inside a turn is not hidden from the check:
\* the same loop exists with a grab row (ngAtt = 0), where only AtCap covers
\* it (MC_settles_fenced, MC_vhistory).
NgAtCap(d) ==
    /\ cl[d] \in {"failed", "completed"}
    /\ ngAtt[d] = Cap
    /\ \/ st[d] = "Downloading" /\ (ngDefer[d] \/ ngWaited[d])
       \/ st[d] \in {"FailedPending", "ImportPending", "Importing"} /\ ngWaited[d]

\* The same rule for the failure-retry ladder (fork P56): an unconfirmed
\* failure pass (RecordingFailed, a panicked worker) is retried every 15 min
\* at the cap. FailedPending is the state both while waiting and while the
\* pass runs, so: not in flight, quiet while the window is open or after it
\* elapsed; in flight, only after it elapsed (`fWaited`, set by FClock,
\* cleared by the next unconfirmed result). A dispatch that skips the window
\* is not settled.
FAtCap(d) ==
    /\ st[d] = "FailedPending" /\ fAtt[d] = Cap
    /\ IF wk[d] = "none" THEN fDefer[d] \/ fWaited[d] ELSE fWaited[d]

Quiet(d) ==
    \/ st[d] \in {"Imported", "ImportedSeeding", "ImportBlocked", "Missing"}
    \/ st[d] = "Failed" /\ bl[d]
    \/ st[d] = "None" /\ cl[d] = "gone"
    \/ st[d] \in {"None", "Downloading"} /\ cl[d] \in {"downloading", "stalled"}   \* not finished
    \* a stall failure: the next one waits a whole stall timeout (StallTimeout),
    \* also when the torrent resumes before its failure pass is merged
    \/ st[d] = "FailedPending" /\ (cl[d] = "stalled" \/ stallFp[d])
    \* waits on the client: the per-tick completed check re-reads, no worker runs
    \/ st[d] = "ImportPending" /\ wait[d] /\ hist[d] = "rolled"
    \/ AtCap(d)
    \/ NgAtCap(d)
    \/ FAtCap(d)

Settles == \A d \in Downloads : <>[]Quiet(d)

\* (d) A blocklisted failed release is re-searched (its wanted scope reopened),
\* unless the download no longer needs Scryer to: an import landed (a landed
\* import completes its scopes, complete_acquisition_scope_for_title,
\* app/ports.rs:10087-10113) or it is held for the operator (ImportBlocked),
\* the states the handled-failure sweep leaves alone (client_snapshot.rs:1196).
\* Fork P62 property edit: was `bl[d] ~> reopened[d]`; after a restart cut the
\* gate's pass the retried pass may land in either before the sweep's turn.
ReSearched ==
    \A d \in Downloads :
        bl[d] ~> (reopened[d] \/ dur[d] \in {"imported", "imported_seeding", "import_blocked"})

\* (f) Fork P112: a grab held for the operator does not hold its scope for
\* good once there is nothing left to fix: client and files both gone, its
\* scope is reopened. Only with a recorded folder (`dir`): a job that left the
\* client before its first pass (the lookup-miss exit) has none, and once a
\* restart drops its cached row it stays held (SKILL.md, Known findings).
BlockedReleased ==
    \A d \in Downloads :
        (dur[d] = "import_blocked" /\ grab[d] /\ dir[d] /\ cl[d] = "gone" /\ outGone[d])
            ~> reopened[d]
=============================================================================
