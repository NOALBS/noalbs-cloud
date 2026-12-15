CREATE TABLE stream_info_grants (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    switcher_id UUID NOT NULL,
    chat_channel_id UUID NOT NULL,
    platform oauth2_provider NOT NULL,
    access_token BYTEA,
    refresh_token BYTEA,
    expires_at TIMESTAMPTZ,
    scopes TEXT[] NOT NULL,
    status TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'revoked')),
    authorized_by UUID REFERENCES users ON DELETE SET NULL,
    UNIQUE (switcher_id, chat_channel_id),
    FOREIGN KEY (switcher_id, chat_channel_id) REFERENCES switcher_chat_channels ON DELETE CASCADE
);

CREATE TABLE stream_info_presets (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    switcher_id UUID NOT NULL REFERENCES switchers ON DELETE CASCADE,
    name TEXT NOT NULL,
    fields JSONB NOT NULL,
    UNIQUE (switcher_id, name)
);
