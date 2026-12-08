ALTER TABLE switchers ADD UNIQUE (id, workspace_id);

ALTER TABLE stream_servers
    ADD COLUMN shared_from_feed_id UUID,
    ADD COLUMN shared_workspace_id UUID,
    ADD FOREIGN KEY (switcher_id, shared_workspace_id) REFERENCES switchers (id, workspace_id),
    ADD FOREIGN KEY (shared_workspace_id, shared_from_feed_id)
        REFERENCES received_feeds (workspace_id, feed_id) MATCH FULL ON DELETE CASCADE,
    ADD UNIQUE (switcher_id, shared_from_feed_id),
    ADD CHECK (shared_from_feed_id IS NULL OR (stats_url = '' AND details = '{}'::jsonb));

CREATE INDEX stream_servers_received_feed ON stream_servers (shared_from_feed_id, shared_workspace_id)
    WHERE shared_from_feed_id IS NOT NULL;

CREATE FUNCTION remove_unlinked_feed_servers() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM stream_servers WHERE shared_from_feed_id = NEW.id;
    RETURN NEW;
END;
$$;

CREATE TRIGGER feeds_remove_unlinked_servers
    AFTER UPDATE OF stream_server_id ON feeds FOR EACH ROW
    WHEN (OLD.stream_server_id IS NOT NULL AND NEW.stream_server_id IS NULL)
    EXECUTE FUNCTION remove_unlinked_feed_servers();

CREATE FUNCTION remove_linked_server_combinations() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM scene_rules WHERE id IN (
        SELECT scene_rule_id FROM scene_rule_servers WHERE stream_server_id = OLD.id
    );
    RETURN OLD;
END;
$$;

CREATE TRIGGER stream_servers_remove_linked_combinations
    BEFORE DELETE ON stream_servers FOR EACH ROW WHEN (OLD.shared_from_feed_id IS NOT NULL)
    EXECUTE FUNCTION remove_linked_server_combinations();
