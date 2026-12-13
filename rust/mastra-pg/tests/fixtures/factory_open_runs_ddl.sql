CREATE TABLE "factory_open_run_imports" (
    "kickoff_id" TEXT NOT NULL PRIMARY KEY,
    "imported_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "factory_open_runs" (
    "kickoff_id" TEXT NOT NULL PRIMARY KEY,
    "binding_id" TEXT NOT NULL,
    "role" TEXT NOT NULL,
    "started_by" TEXT NOT NULL,
    "org_id" TEXT NOT NULL,
    "factory_project_id" TEXT NOT NULL,
    "work_item_id" TEXT NOT NULL,
    "work_item_name" TEXT,
    "session_id" TEXT NOT NULL,
    "thread_id" TEXT NOT NULL,
    "branch" TEXT NOT NULL,
    "owner_id" TEXT,
    "heartbeat_at" BIGINT,
    "started_at" BIGINT,
    "end_reason" TEXT,
    "ended_at" BIGINT,
    "closed_at" BIGINT,
    "created_at" TIMESTAMPTZ NOT NULL
);

CREATE INDEX "factory_open_runs_thread"
    ON "factory_open_runs" USING btree ("thread_id");
