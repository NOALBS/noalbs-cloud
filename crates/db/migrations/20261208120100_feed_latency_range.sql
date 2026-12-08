ALTER TABLE feeds
    DROP CONSTRAINT feeds_latency_ms_check,
    ADD CONSTRAINT feeds_latency_ms_check CHECK (latency_ms BETWEEN 0 AND 65535);
