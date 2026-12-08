CREATE TABLE feeds (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    workspace_id UUID NOT NULL REFERENCES workspaces ON DELETE CASCADE,
    name TEXT NOT NULL,
    protocol TEXT NOT NULL,
    playback_url TEXT NOT NULL,
    encrypted_passphrase TEXT,
    latency_ms INTEGER CHECK (latency_ms BETWEEN 20 AND 10000),
    stream_server_id UUID REFERENCES stream_servers ON DELETE SET NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (workspace_id, name)
);

CREATE INDEX feeds_stream_server_id_idx ON feeds (stream_server_id);

CREATE TRIGGER feeds_set_updated_at
BEFORE UPDATE ON feeds FOR EACH ROW EXECUTE FUNCTION set_updated_at ();
