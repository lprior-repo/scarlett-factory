CREATE TABLE IF NOT EXISTS scarlett_knowledge_evidence_links (
    org_id TEXT NOT NULL,
    project_id TEXT NOT NULL,
    instance_key TEXT NOT NULL,
    source_page_id TEXT NOT NULL,
    target_page_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('depends_on', 'evidence')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (org_id, project_id, instance_key, source_page_id, target_page_id, kind),
    FOREIGN KEY (org_id, project_id, instance_key, source_page_id) REFERENCES scarlett_knowledge_pages (org_id, project_id, instance_key, id),
    FOREIGN KEY (org_id, project_id, instance_key, target_page_id) REFERENCES scarlett_knowledge_pages (org_id, project_id, instance_key, id),
    CHECK (source_page_id <> target_page_id)
);
CREATE INDEX IF NOT EXISTS scarlett_knowledge_evidence_reverse_idx ON scarlett_knowledge_evidence_links (org_id, project_id, instance_key, target_page_id, kind, source_page_id);
