-- OBS sources whose stream NOALBS replaces while a server is in use. Only
-- obs-link writes to them. `original` is what the streamer had in the source,
-- to put back, and `written` what NOALBS put there (both encrypted: playback
-- URLs can hold keys). They mustn't go with a feed, a share or a server: the
-- original still has to be restored then.
CREATE TABLE swapped_sources (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    switcher_id UUID NOT NULL REFERENCES switchers ON DELETE CASCADE,
    input_uuid UUID NOT NULL,
    input_name TEXT NOT NULL,
    original TEXT,
    -- The workspace's own feed the original plays, if any: its address may change.
    original_feed_id UUID REFERENCES feeds ON DELETE SET NULL,
    -- That feed's `updated_at` when its address was last put in `original`.
    original_feed_at TIMESTAMPTZ,
    written TEXT,
    -- No reference: a feed that is gone is what tells to restore the original.
    playing_feed_id UUID,
    -- The streamer changed the source while this server was in use: it's left
    -- alone until another one is.
    held_for_server_id UUID,
    problem TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (switcher_id, input_uuid),
    CHECK (written IS NULL OR original IS NOT NULL)
);

CREATE INDEX swapped_sources_original_feed ON swapped_sources (original_feed_id)
    WHERE original_feed_id IS NOT NULL;

CREATE TRIGGER swapped_sources_set_updated_at
BEFORE UPDATE ON swapped_sources FOR EACH ROW EXECUTE FUNCTION set_updated_at ();

-- The feed a source plays while a stream server is in use.
CREATE TABLE feed_sources (
    stream_server_id UUID NOT NULL REFERENCES stream_servers ON DELETE CASCADE,
    feed_id UUID NOT NULL REFERENCES feeds ON DELETE CASCADE,
    source_id UUID NOT NULL REFERENCES swapped_sources ON DELETE CASCADE,
    PRIMARY KEY (stream_server_id, feed_id),
    UNIQUE (stream_server_id, source_id)
);

CREATE INDEX feed_sources_feed ON feed_sources (feed_id);
CREATE INDEX feed_sources_source ON feed_sources (source_id);
