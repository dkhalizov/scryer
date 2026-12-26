-- fork (P160): the account's display name as the media server gave it on the
-- sweep that wrote the row. NULL when the server named nobody for the id.
ALTER TABLE media_server_audience_plays ADD COLUMN account_name TEXT;
-- When the row was read. A failed sweep removes the connection's read marker
-- and keeps its rows, so the rows carry their own date. NULL on older rows.
ALTER TABLE media_server_audience_plays ADD COLUMN read_at timestamp with time zone;
-- The watched filter looks plays up by title and episode; this also serves
-- every title-only read the old index did.
CREATE INDEX idx_media_server_audience_plays_title_episode
    ON media_server_audience_plays(scryer_title_id, scryer_episode_id);
DROP INDEX idx_media_server_audience_plays_title;
