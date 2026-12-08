CREATE TABLE feed_obs_updates (
    LIKE feed_obs_cleanup INCLUDING ALL,
    FOREIGN KEY (switcher_id) REFERENCES switchers ON DELETE CASCADE,
    FOREIGN KEY (feed_id) REFERENCES feeds ON DELETE CASCADE
);
CREATE INDEX feed_obs_updates_feed ON feed_obs_updates (feed_id);

CREATE FUNCTION queue_departing_obs_updates() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    WITH obsolete AS (
        DELETE FROM feed_obs_updates u USING switchers sw
        WHERE u.switcher_id = sw.id AND sw.workspace_id = OLD.workspace_id
          AND u.feed_id = OLD.feed_id
        RETURNING u.switcher_id, u.feed_id, u.playback_url, u.encrypted_passphrase,
                  u.latency_ms, u.created_at
    )
    INSERT INTO feed_obs_cleanup
        (switcher_id, feed_id, playback_url, encrypted_passphrase, latency_ms, created_at)
    SELECT * FROM obsolete;
    RETURN NULL;
END;
$$;

CREATE TRIGGER queue_departing_obs_updates
    AFTER DELETE ON received_feeds FOR EACH ROW EXECUTE FUNCTION queue_departing_obs_updates();
