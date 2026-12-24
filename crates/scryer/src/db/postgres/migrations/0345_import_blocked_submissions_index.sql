-- fork (P112, D155; upstream 0384): each full download-client listing reads the
-- submissions whose stored state is import-blocked, to release those whose
-- client and files have both let go of them. The predicate is a literal, so
-- SQLite can use this partial index too.
CREATE INDEX IF NOT EXISTS idx_download_submissions_import_blocked
    ON download_submissions(id)
    WHERE tracked_state = 'import_blocked';
