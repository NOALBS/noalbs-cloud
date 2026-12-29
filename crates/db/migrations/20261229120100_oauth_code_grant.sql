ALTER TABLE oauth_authorization_codes
    ADD COLUMN grant_id uuid REFERENCES oauth_grants (id) ON DELETE CASCADE;

CREATE INDEX oauth_authorization_codes_grant_id ON oauth_authorization_codes (grant_id);
