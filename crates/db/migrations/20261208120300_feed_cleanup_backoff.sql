ALTER TABLE feed_obs_cleanup
    ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0,
    ADD COLUMN created_at TIMESTAMPTZ NOT NULL DEFAULT now();

CREATE INDEX feed_obs_cleanup_created ON feed_obs_cleanup (created_at);
