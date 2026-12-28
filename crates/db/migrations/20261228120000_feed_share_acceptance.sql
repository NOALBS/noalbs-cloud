-- Who accepted a shared feed and when, for the person who shared it. Not known
-- for feeds accepted before this.
ALTER TABLE received_feeds
    ADD COLUMN accepted_by UUID REFERENCES users ON DELETE SET NULL,
    ADD COLUMN accepted_at TIMESTAMPTZ;

CREATE INDEX received_feeds_accepted_by ON received_feeds (accepted_by);
