use sqlx::PgConnection;

const INSTALL: &str = r#"
DROP FUNCTION IF EXISTS public.scarlett_legacy_project_id(text, text);

CREATE OR REPLACE FUNCTION public.scarlett_legacy_project_id(
    legacy_thread text,
    legacy_resource text,
    stored_project text DEFAULT NULL
) RETURNS text
LANGUAGE plpgsql
STABLE
SET search_path = public, pg_temp
AS $function$
DECLARE
    matched_count bigint;
    full_count bigint;
    project_count bigint;
    proven_org text;
    proven_project text;
    resolved_project text;
    wanted text := NULLIF(stored_project, '');
BEGIN
    IF to_regclass('public.factory_run_bindings') IS NOT NULL
       AND to_regclass('public.factory_projects') IS NOT NULL
       AND (NULLIF(legacy_thread, '') IS NOT NULL OR NULLIF(legacy_resource, '') IS NOT NULL) THEN
        EXECUTE $query$
            WITH matching AS (
                SELECT b.org_id, b.factory_project_id,
                       ($1 IS NULL OR b.thread_id = $1)
                           AND ($2 IS NULL OR b.resource_id = $2) AS full_match
                FROM public.factory_run_bindings b
                WHERE ($1 IS NOT NULL AND b.thread_id = $1)
                   OR ($2 IS NOT NULL AND b.resource_id = $2)
            )
            SELECT count(*),
                   count(*) FILTER (WHERE full_match),
                   count(DISTINCT (org_id, factory_project_id)) FILTER (WHERE full_match),
                   min(org_id) FILTER (WHERE full_match),
                   min(factory_project_id) FILTER (WHERE full_match)
            FROM matching
        $query$
        INTO matched_count, full_count, project_count, proven_org, proven_project
        USING NULLIF(legacy_thread, ''), NULLIF(legacy_resource, '');
        IF matched_count > 0 THEN
            IF full_count > 0 AND project_count = 1 THEN
                EXECUTE $query$
                    SELECT p.id::text FROM public.factory_projects p
                    WHERE p.org_id = $1 AND p.id::text = $2
                $query$
                INTO resolved_project
                USING proven_org, proven_project;
            END IF;
            IF wanted IS NOT NULL THEN
                RETURN CASE WHEN resolved_project = wanted THEN wanted ELSE NULL END;
            END IF;
            RETURN resolved_project;
        END IF;
    END IF;
    IF to_regclass('public.factory_projects') IS NOT NULL THEN
        EXECUTE $query$
            SELECT min(id::text) FROM public.factory_projects HAVING count(*) = 1
        $query$
        INTO resolved_project;
        IF wanted IS NOT NULL THEN
            RETURN CASE WHEN resolved_project = wanted THEN wanted ELSE NULL END;
        END IF;
        RETURN resolved_project;
    END IF;
    RETURN NULL;
END
$function$;

CREATE OR REPLACE FUNCTION public.scarlett_legacy_snapshot_thread(snapshot jsonb)
RETURNS text
LANGUAGE sql
STABLE
SET search_path = public, pg_temp
AS $function$
    WITH stream AS (
        SELECT payload.stream_state -> 'messageList' -> 'memoryInfo' AS memory_info
        FROM jsonb_each(COALESCE(snapshot -> 'context', '{}'::jsonb)) AS step
        CROSS LATERAL (
            SELECT step.value -> 'suspendPayload' -> '__streamState' AS stream_state
        ) AS payload
        WHERE step.value ->> 'status' = 'suspended'
          AND jsonb_typeof(payload.stream_state) = 'object'
        LIMIT 1
    ), selected AS (
        SELECT CASE
            WHEN EXISTS (SELECT 1 FROM stream) THEN
                (SELECT memory_info ->> 'threadId' FROM stream)
            WHEN jsonb_typeof(snapshot #> '{context,input,messageListState,memoryInfo}') = 'object' THEN
                snapshot #>> '{context,input,messageListState,memoryInfo,threadId}'
        END AS thread_id
    )
    SELECT COALESCE(NULLIF((SELECT thread_id FROM selected), ''), NULLIF(snapshot ->> 'threadId', ''))
$function$;
"#;

pub async fn install_in(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(INSTALL).execute(connection).await?;
    Ok(())
}

pub async fn resolve(
    connection: &mut PgConnection,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT public.scarlett_legacy_project_id($1, $2)")
        .bind(thread_id)
        .bind(resource_id)
        .fetch_one(connection)
        .await
}

pub async fn resolve_snapshot(
    connection: &mut PgConnection,
    snapshot: &serde_json::Value,
    resource_id: Option<&str>,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT public.scarlett_legacy_project_id(public.scarlett_legacy_snapshot_thread($1), $2)",
    )
    .bind(snapshot)
    .bind(resource_id)
    .fetch_one(connection)
    .await
}

pub async fn resolve_snapshot_stored(
    connection: &mut PgConnection,
    snapshot: &serde_json::Value,
    resource_id: Option<&str>,
    stored_project: &str,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT public.scarlett_legacy_project_id(\
         public.scarlett_legacy_snapshot_thread($1), $2, $3)",
    )
    .bind(snapshot)
    .bind(resource_id)
    .bind(stored_project)
    .fetch_one(connection)
    .await
}
