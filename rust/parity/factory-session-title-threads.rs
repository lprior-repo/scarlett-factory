//! Resolve the newest Factory-owned conversation thread for a session title update.

use sqlx::PgConnection;

pub(super) struct Session<'a> {
    pub(super) id: &'a str,
    pub(super) org: &'a str,
    pub(super) user: &'a str,
    pub(super) project: Option<&'a str>,
    pub(super) branch: Option<&'a str>,
    pub(super) origin_session: Option<&'a str>,
    pub(super) visibility: &'a str,
}

// Own, stamped, and legacy threads enter the original stable sort in that order.
// PostgreSQL orders each list by its full timestamp and ID before JS compares milliseconds.
const NEWEST_NAMABLE_THREAD: &str = r#"
    WITH scope AS (
        SELECT CASE WHEN $5 LIKE 'slack/%' OR NULLIF($6::text, '') IS NOT NULL
                    THEN CASE WHEN $7 = 'private' THEN $3 ELSE NULLIF($4, '') END
                    END AS shared_id,
               EXISTS (SELECT 1 FROM factory_run_bindings
                       WHERE org_id = $2 AND factory_project_id = NULLIF($4, '')
                         AND session_id = $1) AS run_bound
    ), resolved AS (
        SELECT CASE WHEN scope.shared_id IS NOT NULL THEN
                    CASE WHEN own."resourceId" IN ($1, scope.shared_id)
                         THEN own."resourceId" ELSE scope.shared_id END
               WHEN NULLIF(own."resourceId", '') IS NOT NULL
                    AND (own."resourceId" IN ($1, $3)
                         OR (own."resourceId" = $4 AND (scope.run_bound OR $7 = 'org')))
                    THEN own."resourceId"
               WHEN $7 = 'org' THEN COALESCE(NULLIF($4, ''), $3)
               ELSE $3 END AS resource_id
        FROM scope LEFT JOIN mastra_threads own ON own.id = $1
    ), candidates AS (
        SELECT t.id, COALESCE(t."updatedAtZ", t."updatedAt") AS updated_at, 0 AS entry
        FROM mastra_threads t CROSS JOIN resolved r
        WHERE t.id = $1 AND t."resourceId" = r.resource_id
        UNION ALL
        SELECT t.id, COALESCE(t."updatedAtZ", t."updatedAt"), 1 AS entry
        FROM mastra_threads t CROSS JOIN resolved r
        WHERE t."resourceId" = r.resource_id
          AND t.metadata::jsonb @> jsonb_build_object('factorySessionId', $1)
          AND NOT ($7 = 'private' AND NULLIF($4, '') IS NOT NULL AND r.resource_id = $4)
          AND t.metadata::jsonb -> 'forkedSubagent' IS DISTINCT FROM 'true'::jsonb
        UNION ALL
        SELECT t.id, COALESCE(t."updatedAtZ", t."updatedAt"), 2 AS entry
        FROM mastra_threads t
        WHERE t."resourceId" = $1
          AND (t.id = $1 OR t.metadata::jsonb @> jsonb_build_object('factorySessionId', $1))
          AND t.metadata::jsonb -> 'forkedSubagent' IS DISTINCT FROM 'true'::jsonb
    )
    SELECT id FROM candidates
    ORDER BY floor(extract(epoch FROM updated_at) * 1000) DESC,
             entry ASC, updated_at DESC, id DESC
    LIMIT 1"#;

pub(super) async fn newest_namable_thread(
    connection: &mut PgConnection,
    session: &Session<'_>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar::<_, String>(NEWEST_NAMABLE_THREAD)
        .bind(session.id)
        .bind(session.org)
        .bind(session.user)
        .bind(session.project)
        .bind(session.branch)
        .bind(session.origin_session)
        .bind(session.visibility)
        .fetch_optional(connection)
        .await
}

// memory-settings base.js `get`: the owner's row, read only for its `observerModelId`. A missing
// row and an empty value both mean the title uses the configured observer model.
const STORED_OBSERVER_MODEL: &str = "SELECT observer_model_id FROM memory_settings \
    WHERE org_id = $1 AND user_id = $2";

pub(super) async fn stored_observer_model(
    connection: &mut PgConnection,
    org: &str,
    user: &str,
) -> Result<Option<String>, sqlx::Error> {
    let observer = sqlx::query_scalar::<_, Option<String>>(STORED_OBSERVER_MODEL)
        .bind(org)
        .bind(user)
        .fetch_optional(connection)
        .await?;
    Ok(observer.flatten().filter(|model| !model.is_empty()))
}

/// The original's `TITLE_WINDOW_MESSAGES`: the newest messages the title is generated from.
pub(super) const TITLE_WINDOW_MESSAGES: i64 = 20;

// agent-controller.ts generateThreadTitle: `queryThreadMessages` by thread only, newest first.
const RECENT_MESSAGES: &str = "SELECT role, content::text AS content FROM mastra_messages \
    WHERE thread_id = $1 ORDER BY \"createdAt\" DESC, \"id\" DESC LIMIT 20";

// agent-controller.ts persistThreadRow for a generated title: the title is unpinned, so automatic
// naming resumes. Unlike the manual rename's pin, this writes `titlePinned: false`.
const PERSIST_GENERATED_TITLE: &str = r#"UPDATE mastra_threads SET title = $2,
    metadata = (CASE WHEN jsonb_typeof(metadata::jsonb) = 'object' THEN metadata::jsonb
                    ELSE '{}'::jsonb END) || '{"titlePinned":false}'::jsonb,
    "updatedAt" = stamp.now, "updatedAtZ" = stamp.now
    FROM (SELECT date_trunc('milliseconds', clock_timestamp()) AS now) stamp
    WHERE id = $1"#;

/// The window's `(role, raw content)` pairs in conversation order.
pub(super) async fn recent_messages(
    connection: &mut PgConnection,
    thread_id: &str,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let mut rows = sqlx::query_as::<_, (String, String)>(RECENT_MESSAGES)
        .bind(thread_id)
        .fetch_all(connection)
        .await?;
    rows.reverse();
    Ok(rows)
}

pub(super) async fn persist_generated_title(
    connection: &mut PgConnection,
    thread_id: &str,
    title: &str,
) -> Result<u64, sqlx::Error> {
    sqlx::query(PERSIST_GENERATED_TITLE)
        .bind(thread_id)
        .bind(title)
        .execute(connection)
        .await
        .map(|outcome| outcome.rows_affected())
}
