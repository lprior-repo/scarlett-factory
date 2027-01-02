CREATE UNIQUE INDEX IF NOT EXISTS scarlett_experiment_results_scorer_job_fk_idx
    ON scarlett_experiment_results (id,"experimentId","itemId",attempt);

CREATE TABLE IF NOT EXISTS scarlett_experiment_scorer_jobs (
    id TEXT PRIMARY KEY,
    "experimentId" TEXT NOT NULL,
    "itemId" TEXT NOT NULL,
    attempt INTEGER NOT NULL CHECK (attempt >= 0),
    "resultId" TEXT NOT NULL,
    "datasetId" TEXT NOT NULL,
    "targetId" TEXT NOT NULL,
    "scorerIds" JSONB NOT NULL CHECK (jsonb_typeof("scorerIds") = 'array'),
    "scorerVersions" JSONB,
    "organizationId" TEXT NOT NULL,
    "projectId" TEXT,
    "userId" TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    "claimToken" TEXT,
    "leaseUntil" TIMESTAMPTZ,
    scores JSONB,
    "scoreIds" TEXT[] NOT NULL DEFAULT '{}',
    "createdAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    "updatedAt" TIMESTAMPTZ NOT NULL DEFAULT statement_timestamp(),
    UNIQUE ("experimentId","itemId",attempt),
    FOREIGN KEY ("resultId","experimentId","itemId",attempt)
        REFERENCES scarlett_experiment_results (id,"experimentId","itemId",attempt) ON DELETE CASCADE,
    CHECK ((status = 'pending' AND "claimToken" IS NULL AND "leaseUntil" IS NULL AND scores IS NULL)
        OR (status = 'running' AND "claimToken" IS NOT NULL AND "leaseUntil" IS NOT NULL AND scores IS NULL)
        OR (status IN ('completed','failed') AND "claimToken" IS NULL AND "leaseUntil" IS NULL AND scores IS NOT NULL))
);

ALTER TABLE scarlett_experiment_scorer_jobs ADD COLUMN IF NOT EXISTS "projectId" TEXT;

CREATE INDEX IF NOT EXISTS scarlett_experiment_scorer_jobs_claim_idx
    ON scarlett_experiment_scorer_jobs ("createdAt",id) WHERE status IN ('pending','running');
