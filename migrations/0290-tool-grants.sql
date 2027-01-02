CREATE TABLE IF NOT EXISTS controller_thread_category_grants (
    thread_id text NOT NULL REFERENCES scarlett_threads(id) ON DELETE CASCADE,
    resource_id text NOT NULL,
    category text NOT NULL CHECK (category IN ('read', 'edit', 'execute', 'mcp', 'other')),
    tool_name text NOT NULL,
    granted_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (thread_id, category)
);
CREATE INDEX IF NOT EXISTS controller_thread_category_grants_resource_idx
    ON controller_thread_category_grants (resource_id, thread_id);
