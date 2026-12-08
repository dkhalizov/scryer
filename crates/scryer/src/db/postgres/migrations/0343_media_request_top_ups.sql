-- A request approved as a season top-up of a series the library already held
-- (fork P69). The row links that title through created_title_id, so its
-- requester and lease show on the title, but the request did not create it:
-- the maintenance requester and origin facts never read such a row as the
-- title's creator.
ALTER TABLE media_requests ADD COLUMN tops_up_title BOOLEAN NOT NULL DEFAULT FALSE;
