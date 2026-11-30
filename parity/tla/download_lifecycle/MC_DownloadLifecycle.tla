------------------------ MODULE MC_DownloadLifecycle ------------------------
(* TLC entry point. Each MC_*.cfg next to this file picks the constants     *)
(* (bounds and which environment preconditions are allowed) and the one     *)
(* property it checks; parity/tla/run.sh runs them.                         *)
EXTENDS DownloadLifecycle
=============================================================================
