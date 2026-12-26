-- fork (P165): plays of episodes since deleted from the media server, matched to
-- Scryer's by show name and episode number. Apart from the audience plays
-- because no maintenance rule may read them: only the watched-by view does.
CREATE TABLE media_server_removed_plays (
    connection_id TEXT NOT NULL
        REFERENCES media_server_connections(id) ON DELETE CASCADE,
    external_account_id TEXT NOT NULL CHECK (external_account_id <> ''),
    account_name TEXT,
    scryer_title_id TEXT NOT NULL,
    scryer_episode_id TEXT NOT NULL,
    last_played_at timestamp with time zone,
    read_at timestamp with time zone NOT NULL,
    PRIMARY KEY (connection_id, external_account_id, scryer_episode_id)
);
CREATE INDEX idx_media_server_removed_plays_title_episode
    ON media_server_removed_plays(scryer_title_id, scryer_episode_id);
