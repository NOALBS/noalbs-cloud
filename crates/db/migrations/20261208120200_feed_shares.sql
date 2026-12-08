CREATE TABLE feed_shares (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    feed_id UUID NOT NULL REFERENCES feeds ON DELETE CASCADE,
    code_hash BYTEA NOT NULL UNIQUE,
    label TEXT,
    expires_at TIMESTAMPTZ,
    max_uses INTEGER CHECK (max_uses > 0),
    uses INTEGER NOT NULL DEFAULT 0,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (id, feed_id)
);

CREATE INDEX feed_shares_feed_id ON feed_shares (feed_id);
CREATE INDEX feed_shares_expiry ON feed_shares (expires_at) WHERE expires_at IS NOT NULL;

CREATE TABLE received_feeds (
    feed_id UUID NOT NULL,
    workspace_id UUID NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    share_id UUID NOT NULL,
    PRIMARY KEY (workspace_id, feed_id),
    FOREIGN KEY (share_id, feed_id) REFERENCES feed_shares (id, feed_id) ON DELETE CASCADE
);

CREATE INDEX received_feeds_share_id ON received_feeds (share_id, feed_id);
CREATE INDEX received_feeds_feed_id ON received_feeds (feed_id);

CREATE TABLE feed_obs_cleanup (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    switcher_id UUID NOT NULL REFERENCES switchers ON DELETE CASCADE,
    feed_id UUID NOT NULL,
    playback_url TEXT NOT NULL,
    encrypted_passphrase TEXT,
    latency_ms INTEGER,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX feed_obs_cleanup_due ON feed_obs_cleanup (next_attempt_at);
CREATE INDEX feed_obs_cleanup_switcher ON feed_obs_cleanup (switcher_id);
