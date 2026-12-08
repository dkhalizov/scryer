-- fork (P71, D117): list season top-ups start from a baseline.
-- seen_seasons_json: the seasons of an in-library series a list item has
-- already seen (JSON array of season numbers). NULL until the item is first
-- seen in the library; then it is recorded and nothing is requested for it,
-- unless the item joined the list after the list's baseline.
-- seasons_baseline_at: the end of the list's first completed sync on this
-- release. NULL for every existing list, so its next sync is its baseline and
-- files no burst of top-ups.
ALTER TABLE list_memberships ADD COLUMN seen_seasons_json JSONB;
ALTER TABLE list_subscriptions ADD COLUMN seasons_baseline_at TIMESTAMPTZ;
