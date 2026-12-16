use super::QueueAdmissionError;
use sqlx::PgPool;

// Constraint names mirrored verbatim in the DDL below; the parent module's
// bound-violation mapping matches these exact names against CHECK violations.
pub(crate) const PAYLOAD_CHECK_CONSTRAINT: &str = "mastra_agent_turn_admissions_payload_check";
pub(crate) const DETAIL_CHECK_CONSTRAINT: &str = "mastra_agent_turn_admissions_detail_check";

const STATEMENTS: [&str; 7] = [
    r#"CREATE TABLE IF NOT EXISTS mastra_agent_turn_admissions (
        admission_id text PRIMARY KEY DEFAULT gen_random_uuid()::text,
        thread_id text NOT NULL REFERENCES mastra_threads(id) ON DELETE CASCADE,
        resource_id text NOT NULL,
        seq bigint NOT NULL,
        state text NOT NULL,
        payload jsonb NOT NULL,
        retry_key text,
        generation bigint NOT NULL DEFAULT 0,
        attempt_owner text,
        effect_token text,
        lease_expires_at bigint,
        effect_lease_expires_at bigint,
        created_at bigint NOT NULL,
        updated_at bigint NOT NULL,
        effect_started_at bigint,
        settled_at bigint,
        outcome_detail jsonb,
        CONSTRAINT mastra_agent_turn_admissions_state_check CHECK (state IN ('queued','reserved','effect_started','completed','known_failed','outcome_unknown')),
        CONSTRAINT mastra_agent_turn_admissions_payload_check CHECK (pg_column_size(payload) <= 65536),
        CONSTRAINT mastra_agent_turn_admissions_detail_check CHECK (outcome_detail IS NULL OR pg_column_size(outcome_detail) <= 16384),
        CONSTRAINT mastra_agent_turn_admissions_retry_key_check CHECK (retry_key IS NULL OR length(retry_key) <= 256),
        CONSTRAINT mastra_agent_turn_admissions_owner_check CHECK (attempt_owner IS NULL OR length(attempt_owner) <= 128),
        CONSTRAINT mastra_agent_turn_admissions_seq_check CHECK (seq > 0),
        CONSTRAINT mastra_agent_turn_admissions_generation_check CHECK (generation >= 0)
    )"#,
    "CREATE UNIQUE INDEX IF NOT EXISTS mastra_agent_turn_admissions_thread_slot ON mastra_agent_turn_admissions(thread_id) WHERE state IN ('reserved','effect_started','outcome_unknown')",
    "CREATE UNIQUE INDEX IF NOT EXISTS mastra_agent_turn_admissions_thread_seq ON mastra_agent_turn_admissions(thread_id, seq)",
    "CREATE UNIQUE INDEX IF NOT EXISTS mastra_agent_turn_admissions_thread_retry ON mastra_agent_turn_admissions(thread_id, retry_key) WHERE retry_key IS NOT NULL",
    r#"CREATE OR REPLACE FUNCTION mastra_admissions_guard_thread_mutation() RETURNS trigger
    LANGUAGE plpgsql AS $$
    DECLARE
        blocked_admission text;
    BEGIN
        IF TG_OP = 'UPDATE' AND OLD."resourceId" IS NOT DISTINCT FROM NEW."resourceId" THEN
            RETURN NEW;
        END IF;
        SELECT admission_id INTO blocked_admission
          FROM mastra_agent_turn_admissions
         WHERE thread_id = OLD.id
           AND state IN ('queued','reserved','effect_started','outcome_unknown')
         ORDER BY seq ASC
         LIMIT 1;
        IF blocked_admission IS NOT NULL THEN
            RAISE EXCEPTION 'thread % has nonterminal agent-turn admission %', OLD.id, blocked_admission
                USING ERRCODE = 'P0001';
        END IF;
        IF TG_OP = 'DELETE' THEN
            RETURN OLD;
        END IF;
        DELETE FROM mastra_agent_turn_admissions WHERE thread_id = OLD.id;
        RETURN NEW;
    END;
    $$"#,
    "DROP TRIGGER IF EXISTS mastra_agent_turn_admissions_thread_guard ON mastra_threads",
    r#"CREATE TRIGGER mastra_agent_turn_admissions_thread_guard
        BEFORE UPDATE OF "resourceId" OR DELETE ON mastra_threads
        FOR EACH ROW EXECUTE FUNCTION mastra_admissions_guard_thread_mutation()"#,
];

pub async fn ensure_admission_schema(pool: &PgPool) -> Result<(), QueueAdmissionError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|source| QueueAdmissionError::Sql {
            operation: "begin",
            source,
        })?;
    // Serialize concurrent installs so catalog writes and the trigger
    // drop/recreate cannot race between sessions.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind("mastra_agent_turn_admissions_schema")
        .execute(&mut *tx)
        .await
        .map_err(|source| QueueAdmissionError::Sql {
            operation: "advisory_lock",
            source,
        })?;
    let threads_present: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('mastra_threads')::text")
            .fetch_one(&mut *tx)
            .await
            .map_err(|source| QueueAdmissionError::Sql {
                operation: "threads_present",
                source,
            })?;
    if threads_present.is_none() {
        return Err(QueueAdmissionError::ThreadNotFound);
    }
    for (index, statement) in STATEMENTS.iter().enumerate() {
        sqlx::query(statement)
            .execute(&mut *tx)
            .await
            .map_err(|source| QueueAdmissionError::Sql {
                operation: schema_operation(index),
                source,
            })?;
    }
    tx.commit()
        .await
        .map_err(|source| QueueAdmissionError::Sql {
            operation: "commit",
            source,
        })?;
    Ok(())
}

const fn schema_operation(index: usize) -> &'static str {
    match index {
        0 => "create_admissions_table",
        1 => "create_thread_slot_index",
        2 => "create_thread_seq_index",
        3 => "create_thread_retry_index",
        4 => "create_thread_guard_function",
        5 => "drop_thread_guard_trigger",
        _ => "create_thread_guard_trigger",
    }
}
