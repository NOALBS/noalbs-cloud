-- An accepted feed whose owner hasn't linked a stream server yet: it joins the
-- workspace's servers once they do. Feeds accepted before this stay as they are.
ALTER TABLE received_feeds ADD COLUMN add_when_linked BOOLEAN NOT NULL DEFAULT false;
