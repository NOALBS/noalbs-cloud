ALTER TABLE switchers
    ADD COLUMN aitum_enabled boolean NOT NULL DEFAULT false,
    ADD COLUMN aitum_destinations text[] NOT NULL DEFAULT '{}';

INSERT INTO noalbs_chat_commands (command, default_role, description) VALUES
    ('aitumstart', 'ADMIN', 'Start a named Aitum Multistream destination'),
    ('aitumstop', 'ADMIN', 'Stop a named Aitum Multistream destination');
