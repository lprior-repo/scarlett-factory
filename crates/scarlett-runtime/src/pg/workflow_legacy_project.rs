use sqlx::PgConnection;

const INSTALL: &str = r#"
CREATE OR REPLACE FUNCTION public.scarlett_legacy_project_id(
    legacy_thread text,
    legacy_resource text
) RETURNS text
LANGUAGE plpgsql
STABLE
SET search_path = public, pg_temp
AS $function$
DECLARE
    binding_count bigint;
    project_count bigint;
    proven_project text;
BEGIN
    IF to_regclass('public.factory_run_bindings') IS NOT NULL
       AND to_regclass('public.factory_projects') IS NOT NULL
       AND (NULLIF(legacy_thread, '') IS NOT NULL OR NULLIF(legacy_resource, '') IS NOT NULL) THEN
        EXECUTE $query$
            SELECT count(*), count(DISTINCT p.id::text), min(p.id::text)
            FROM public.factory_run_bindings b
            JOIN public.factory_projects p
              ON p.org_id = b.org_id AND p.id::text = b.factory_project_id
            WHERE ($1 IS NOT NULL AND b.thread_id = $1)
               OR ($2 IS NOT NULL AND b.resource_id = $2)
        $query$
        INTO binding_count, project_count, proven_project
        USING NULLIF(legacy_thread, ''), NULLIF(legacy_resource, '');
        IF binding_count > 0 THEN
            IF project_count = 1 THEN
                RETURN proven_project;
            END IF;
            RETURN NULL;
        END IF;
    END IF;
    IF to_regclass('public.factory_projects') IS NOT NULL THEN
        EXECUTE $query$
            SELECT min(id::text) FROM public.factory_projects HAVING count(*) = 1
        $query$
        INTO proven_project;
        RETURN proven_project;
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
