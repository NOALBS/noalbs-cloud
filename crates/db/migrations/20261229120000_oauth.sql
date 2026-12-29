-- OAuth2 authorization server: self-service apps, per-workspace user grants
-- (whole workspace or selected switchers), short-lived PKCE authorization codes,
-- and hashed access/refresh tokens.

ALTER TABLE workspaces
    ADD COLUMN apps_admins_only boolean NOT NULL DEFAULT false;

CREATE TABLE oauth_apps (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    client_id text NOT NULL UNIQUE CHECK (char_length(client_id) BETWEEN 1 AND 128),
    client_type text NOT NULL CHECK (client_type IN ('confidential', 'public')),
    client_secret_hash text,
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 100),
    description text NOT NULL DEFAULT '' CHECK (char_length(description) <= 500),
    website_url text CHECK (website_url IS NULL OR char_length(website_url) BETWEEN 1 AND 500),
    privacy_policy_url text CHECK (privacy_policy_url IS NULL OR char_length(privacy_policy_url) BETWEEN 1 AND 500),
    contact_email text CHECK (contact_email IS NULL OR char_length(contact_email) BETWEEN 1 AND 320),
    redirect_uris text[] NOT NULL CHECK (cardinality(redirect_uris) > 0),
    developer_terms_accepted_at timestamptz NOT NULL,
    disabled_at timestamptz,
    disabled_reason text CHECK (disabled_reason IS NULL OR char_length(disabled_reason) <= 500),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT oauth_apps_secret_matches_type CHECK (
        (client_type = 'public' AND client_secret_hash IS NULL)
        OR (client_type = 'confidential' AND client_secret_hash IS NOT NULL)
    )
);

CREATE TRIGGER oauth_apps_set_updated_at
BEFORE UPDATE ON oauth_apps
FOR EACH ROW
EXECUTE FUNCTION set_updated_at ();

CREATE INDEX oauth_apps_owner_user_id ON oauth_apps (owner_user_id);

CREATE TABLE oauth_grants (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    app_id uuid NOT NULL REFERENCES oauth_apps (id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    scopes text[] NOT NULL CHECK (cardinality(scopes) > 0),
    all_switchers boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    revoked_at timestamptz,
    revoked_reason text CHECK (revoked_reason IS NULL OR char_length(revoked_reason) <= 100)
);

CREATE TRIGGER oauth_grants_set_updated_at
BEFORE UPDATE ON oauth_grants
FOR EACH ROW
EXECUTE FUNCTION set_updated_at ();

-- At most one active grant per (app, user, workspace); revoked grants stay as
-- history for 12 months before being purged.
CREATE UNIQUE INDEX oauth_grants_active_unique
    ON oauth_grants (app_id, user_id, workspace_id)
    WHERE revoked_at IS NULL;

CREATE INDEX oauth_grants_user_id ON oauth_grants (user_id);
CREATE INDEX oauth_grants_workspace_id ON oauth_grants (workspace_id);
CREATE INDEX oauth_grants_app_id ON oauth_grants (app_id);
CREATE INDEX oauth_grants_revoked_at ON oauth_grants (revoked_at) WHERE revoked_at IS NOT NULL;

CREATE TABLE oauth_grant_switchers (
    grant_id uuid NOT NULL REFERENCES oauth_grants (id) ON DELETE CASCADE,
    switcher_id uuid NOT NULL REFERENCES switchers (id) ON DELETE CASCADE,
    PRIMARY KEY (grant_id, switcher_id)
);

CREATE INDEX oauth_grant_switchers_switcher_id ON oauth_grant_switchers (switcher_id);

CREATE TABLE oauth_authorization_codes (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code_hash text NOT NULL UNIQUE,
    app_id uuid NOT NULL REFERENCES oauth_apps (id) ON DELETE CASCADE,
    user_id uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    workspace_id uuid NOT NULL REFERENCES workspaces (id) ON DELETE CASCADE,
    redirect_uri text NOT NULL CHECK (char_length(redirect_uri) BETWEEN 1 AND 500),
    code_challenge text NOT NULL CHECK (char_length(code_challenge) BETWEEN 43 AND 128),
    code_challenge_method text NOT NULL DEFAULT 'S256' CHECK (code_challenge_method = 'S256'),
    scopes text[] NOT NULL CHECK (cardinality(scopes) > 0),
    all_switchers boolean NOT NULL DEFAULT false,
    switcher_ids uuid[] NOT NULL DEFAULT '{}',
    expires_at timestamptz NOT NULL,
    used_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX oauth_authorization_codes_expires_at ON oauth_authorization_codes (expires_at);
CREATE INDEX oauth_authorization_codes_user_id ON oauth_authorization_codes (user_id);

CREATE TABLE oauth_tokens (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    grant_id uuid NOT NULL REFERENCES oauth_grants (id) ON DELETE CASCADE,
    token_kind text NOT NULL CHECK (token_kind IN ('access', 'refresh')),
    token_hash text NOT NULL UNIQUE,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    rotated_at timestamptz,
    revoked_at timestamptz
);

CREATE INDEX oauth_tokens_grant_id ON oauth_tokens (grant_id);
CREATE INDEX oauth_tokens_expires_at ON oauth_tokens (expires_at);
