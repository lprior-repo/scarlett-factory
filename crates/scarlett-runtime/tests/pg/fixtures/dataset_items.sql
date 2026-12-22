CREATE TABLE scarlett_dataset_items (
    id text NOT NULL,
    "datasetId" text NOT NULL,
    "datasetVersion" integer NOT NULL,
    "validTo" integer,
    "isDeleted" boolean NOT NULL DEFAULT false,
    input jsonb NOT NULL,
    "groundTruth" jsonb,
    "requestContext" jsonb,
    metadata jsonb,
    "scorerIds" jsonb,
    PRIMARY KEY (id, "datasetVersion")
);

INSERT INTO scarlett_dataset_items
    (id, "datasetId", "datasetVersion", input, "groundTruth", "requestContext", metadata)
VALUES
    ('alpha', 'ds', 1, '{"prompt":"alpha-v1"}', '{"answer":"alpha"}', '{"actor":"fixture"}', '{"tag":"alpha"}'),
    ('beta', 'ds', 1, '{"prompt":"beta-v1"}', '{"answer":"beta-v1"}', '{"actor":"fixture"}', '{"tag":"beta-v1"}');

UPDATE scarlett_dataset_items SET "scorerIds" = '["accuracy"]' WHERE id = 'alpha';
