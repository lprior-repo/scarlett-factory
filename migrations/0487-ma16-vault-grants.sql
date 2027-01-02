CREATE TABLE IF NOT EXISTS scarlett_vault_grants (
    id text PRIMARY KEY,
    "keyId" text NOT NULL,
    mac text NOT NULL,
    "orgId" text NOT NULL,
    "projectId" text,
    "environmentId" text,
    "ownerKind" text NOT NULL,
    "ownerId" text NOT NULL,
    label text NOT NULL,
    hosts jsonb NOT NULL,
    credential jsonb NOT NULL,
    "delegateAgentId" text,
    "secretCiphertext" text,
    "createdAt" timestamptz NOT NULL,
    "revokedAt" timestamptz
);

CREATE INDEX IF NOT EXISTS idx_vault_grants_owner
    ON scarlett_vault_grants ("orgId", "ownerKind", "ownerId")
    WHERE "revokedAt" IS NULL;
