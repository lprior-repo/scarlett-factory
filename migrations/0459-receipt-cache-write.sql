ALTER TABLE flow.model_receipt
    ADD COLUMN IF NOT EXISTS cache_write_tokens bigint CHECK (cache_write_tokens >= 0),
    ADD COLUMN IF NOT EXISTS long_cache_write_tokens bigint CHECK (long_cache_write_tokens >= 0);
