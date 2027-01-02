CREATE TABLE IF NOT EXISTS scarlett_knowledge_instances (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    knowledge_key TEXT NOT NULL,
    id TEXT NOT NULL,
    PRIMARY KEY (org_id, project_id, knowledge_key)
);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_pages (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    id TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    parent_id TEXT,
    is_scope BOOLEAN NOT NULL DEFAULT FALSE,
    address TEXT,
    declaration TEXT,
    key TEXT,
    position TEXT NOT NULL DEFAULT '10',
    name TEXT NOT NULL DEFAULT '',
    description TEXT,
    body TEXT,
    schema TEXT,
    type TEXT,
    properties JSONB,
    require_strict_pages BOOLEAN,
    version INTEGER NOT NULL DEFAULT 1,
    created_by JSONB NOT NULL DEFAULT '{}',
    updated_by JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    occurred_at TIMESTAMPTZ,
    deleted_at TIMESTAMPTZ,
    deleted_by TEXT,
    merged_into TEXT,
    PRIMARY KEY (org_id, project_id, instance_key, id)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_pages_parent_idx ON scarlett_knowledge_pages (org_id, project_id, instance_key, parent_id, position, id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_pages_scope_idx ON scarlett_knowledge_pages (org_id, project_id, instance_key, scope_id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_pages_address_idx ON scarlett_knowledge_pages (org_id, project_id, instance_key, address);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_pages_scope_children_idx ON scarlett_knowledge_pages (org_id, project_id, instance_key, parent_id) WHERE is_scope;

CREATE TABLE IF NOT EXISTS scarlett_knowledge_notes (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    id TEXT NOT NULL,
    page_id TEXT NOT NULL,
    text TEXT NOT NULL DEFAULT '',
    when_at TIMESTAMPTZ,
    stamp_scope_ids TEXT[] NOT NULL DEFAULT '{}',
    mentions TEXT[] NOT NULL DEFAULT '{}',
    provenance JSONB NOT NULL DEFAULT '{}',
    version INTEGER NOT NULL DEFAULT 1,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    deleted_at TIMESTAMPTZ,
    deleted_by TEXT,
    PRIMARY KEY (org_id, project_id, instance_key, id)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_notes_page_idx ON scarlett_knowledge_notes (org_id, project_id, instance_key, page_id, created_at, id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_notes_mentions_idx ON scarlett_knowledge_notes USING GIN (mentions);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_notes_stamps_idx ON scarlett_knowledge_notes USING GIN (stamp_scope_ids);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_pins (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    id TEXT NOT NULL,
    page_id TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'page',
    depth INTEGER,
    audience TEXT[] NOT NULL DEFAULT '{}',
    created_by TEXT NOT NULL DEFAULT '',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, instance_key, id),
    UNIQUE (org_id, project_id, instance_key, page_id, kind)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_pins_audience_idx ON scarlett_knowledge_pins USING GIN (audience);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_scope_declarations (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    declaration_key TEXT NOT NULL,
    config JSONB NOT NULL DEFAULT '{}',
    PRIMARY KEY (org_id, project_id, instance_key, declaration_key)
);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_sequences (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    page_id TEXT NOT NULL,
    order_by TEXT NOT NULL DEFAULT 'timeline',
    item_schema JSONB,
    PRIMARY KEY (org_id, project_id, instance_key, page_id)
);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_sequence_items (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    id TEXT NOT NULL,
    sequence_id TEXT NOT NULL,
    external_id TEXT NOT NULL,
    occurred_at TIMESTAMPTZ,
    position TEXT,
    written_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    edited_at TIMESTAMPTZ,
    deleted_at TIMESTAMPTZ,
    type TEXT,
    title TEXT,
    body TEXT,
    links JSONB NOT NULL DEFAULT '[]',
    properties JSONB,
    version INTEGER NOT NULL DEFAULT 1,
    written_by TEXT NOT NULL DEFAULT '',
    page_id TEXT,
    placement_identity JSONB,
    stamp_scope_ids TEXT[],
    PRIMARY KEY (org_id, project_id, instance_key, sequence_id, id),
    UNIQUE (org_id, project_id, instance_key, sequence_id, external_id)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_sequence_items_seq_idx ON scarlett_knowledge_sequence_items (org_id, project_id, instance_key, sequence_id, occurred_at DESC, id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_sequence_items_pos_idx ON scarlett_knowledge_sequence_items (org_id, project_id, instance_key, sequence_id, position, id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_sequence_items_type_idx ON scarlett_knowledge_sequence_items (org_id, project_id, instance_key, sequence_id, type);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_links (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    id BIGINT GENERATED ALWAYS AS IDENTITY,
    source_page_id TEXT NOT NULL,
    source_item_id TEXT,
    kind TEXT NOT NULL,
    ref TEXT,
    to_page_id TEXT,
    to_item_id TEXT,
    count INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (org_id, project_id, instance_key, id),
    UNIQUE NULLS NOT DISTINCT (org_id, project_id, instance_key, source_page_id, source_item_id, kind, ref, to_page_id, to_item_id)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_links_to_idx ON scarlett_knowledge_links (org_id, project_id, instance_key, to_page_id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_links_source_idx ON scarlett_knowledge_links (org_id, project_id, instance_key, source_page_id);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_activity (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    id TEXT NOT NULL,
    action TEXT NOT NULL,
    scope_id TEXT NOT NULL,
    page_id TEXT NOT NULL,
    note_id TEXT,
    provenance JSONB NOT NULL DEFAULT '{}',
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, instance_key, id)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_activity_created_idx ON scarlett_knowledge_activity (org_id, project_id, instance_key, created_at DESC, id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_activity_page_idx ON scarlett_knowledge_activity (org_id, project_id, instance_key, page_id, created_at DESC, id);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_activity_scope_idx ON scarlett_knowledge_activity (org_id, project_id, instance_key, scope_id, created_at DESC, id);

CREATE TABLE IF NOT EXISTS scarlett_knowledge_changes (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    seq BIGINT GENERATED ALWAYS AS IDENTITY,
    kind TEXT NOT NULL,
    op TEXT NOT NULL,
    page_id TEXT,
    scope_id TEXT,
    from_scope_id TEXT,
    note_id TEXT,
    item_id TEXT,
    at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, instance_key, seq),
    UNIQUE (org_id, project_id, instance_key, seq)
);

CREATE INDEX IF NOT EXISTS scarlett_knowledge_changes_follow_idx ON scarlett_knowledge_changes (org_id, project_id, instance_key, seq);
