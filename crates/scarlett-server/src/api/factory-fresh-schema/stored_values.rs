//! Rewrites the JSON keys and string values that servers older than commit 492221dd4 stored
//! inside rows, and that the current code reads under another name.
//!
//! The caller holds an open transaction. Only rows with an old value are rewritten, and a row
//! that already has the new key keeps it.

use serde_json::{Map, Value};
use sqlx::PgConnection;

/// Messages held in memory at a time. One may be several megabytes.
const FETCH_MESSAGES: &str = "FETCH FORWARD 50 FROM stored_messages";

/// Each statement with the table it needs. Some tables exist only after a later startup step.
const STATEMENTS: [(&str, &str); 9] = [
    (
        "scarlett_threads",
        r#"UPDATE public.scarlett_threads SET metadata =
               CASE WHEN NOT metadata ? 'mastra' THEN metadata
                    WHEN NOT metadata ? 'scarlett' THEN metadata - 'mastra'
                        || jsonb_build_object('scarlett', metadata->'mastra')
                    WHEN jsonb_typeof(metadata->'mastra') = 'object'
                         AND jsonb_typeof(metadata->'scarlett') = 'object' THEN metadata
                        || jsonb_build_object('scarlett', (metadata->'mastra') || (metadata->'scarlett'))
                    ELSE metadata END
               || CASE metadata->>'ownerId' WHEN 'mastra-code' THEN '{"ownerId":"scarlett-code"}' ELSE '{}' END::jsonb
               || CASE metadata->>'createdBy' WHEN 'mastra-code' THEN '{"createdBy":"scarlett-code"}' ELSE '{}' END::jsonb
           WHERE jsonb_typeof(metadata) = 'object'
             AND (metadata ? 'mastra' OR metadata->>'ownerId' = 'mastra-code'
                  OR metadata->>'createdBy' = 'mastra-code')"#,
    ),
    (
        "scarlett_prompt_blocks",
        "UPDATE public.scarlett_prompt_blocks SET metadata = metadata - 'mastra.resourceId'
             || jsonb_build_object('scarlett.resourceId', metadata->'mastra.resourceId')
         WHERE jsonb_typeof(metadata) = 'object' AND metadata ? 'mastra.resourceId'
           AND NOT metadata ? 'scarlett.resourceId'",
    ),
    (
        "scarlett_schedules",
        "UPDATE public.scarlett_schedules SET id = '__scarlett_notification_dispatch'
         WHERE id = '__mastra_notification_dispatch' AND NOT EXISTS (
             SELECT 1 FROM public.scarlett_schedules WHERE id = '__scarlett_notification_dispatch')",
    ),
    (
        "scarlett_schedules",
        r#"UPDATE public.scarlett_schedules
           SET target = jsonb_set(target, '{workflowId}', '"__scarlett_notification_dispatcher"')
           WHERE target->>'workflowId' = '__mastra_notification_dispatcher'"#,
    ),
    (
        "scarlett_observability_events",
        "UPDATE public.scarlett_observability_events SET payload = jsonb_set(payload, '{name}',
             to_jsonb(regexp_replace(payload->>'name', '^mastra_', 'scarlett_')))
         WHERE kind = 'metric' AND payload->>'name' LIKE 'mastra\\_model\\_%'",
    ),
    // A replay compares the stored step ids with the ones this server knows.
    (
        "scarlett_workflow_runs",
        "UPDATE public.scarlett_workflow_runs SET header = replace(header::text,
             '\"processor:mastracode-account-start-notice\"',
             '\"processor:scarlettcode-account-start-notice\"')::jsonb
         WHERE workflow_name = 'code-agent-input-processor'
           AND header::text LIKE '%\"processor:mastracode-account-start-notice\"%'",
    ),
    (
        "scarlett_workflow_snapshot",
        "UPDATE public.scarlett_workflow_snapshot SET snapshot = replace(snapshot::text,
             '\"processor:mastracode-account-start-notice\"',
             '\"processor:scarlettcode-account-start-notice\"')::jsonb
         WHERE workflow_name = 'code-agent-input-processor'
           AND snapshot::text LIKE '%\"processor:mastracode-account-start-notice\"%'",
    ),
    (
        "scarlett_workflow_run_entries",
        "UPDATE public.scarlett_workflow_run_entries
         SET step_id = 'processor:scarlettcode-account-start-notice'
         WHERE workflow_name = 'code-agent-input-processor'
           AND step_id = 'processor:mastracode-account-start-notice'",
    ),
    (
        "scarlett_workflow_run_entries",
        "UPDATE public.scarlett_workflow_run_entries SET payload = replace(payload::text,
             '\"processor:mastracode-account-start-notice\"',
             '\"processor:scarlettcode-account-start-notice\"')::jsonb
         WHERE workflow_name = 'code-agent-input-processor'
           AND payload::text LIKE '%\"processor:mastracode-account-start-notice\"%'",
    ),
];

/// Columns that hold a request context, or a workflow graph that names one of its reserved keys.
const CONTEXT_COLUMNS: [(&str, &str); 7] = [
    ("scarlett_dataset_items", "requestContext"),
    ("scarlett_dataset_run_jobs", "requestContext"),
    ("scarlett_schedules", "target"),
    ("scarlett_workflow_definitions", "graph"),
    ("scarlett_workflow_definitions", "schedule"),
    ("scarlett_workflow_runs", "header"),
    ("scarlett_workflow_snapshot", "snapshot"),
];

const RESERVED_CONTEXT_KEYS: &str = "resourceId|threadId|scopes|knowledgePrincipals|user|\
     normalizedUser|userPermissions|userRoles|authToken|isStudio|authMode|inheritedMemory|\
     factoryMemorySettings|durableSegments|controllerRunBinding|messageAuthor";

/// Returns how many times a row was rewritten.
pub(super) async fn run(connection: &mut PgConnection) -> Result<u64, sqlx::Error> {
    let mut rewritten = 0;
    for (table, statement) in STATEMENTS {
        if exists(connection, table).await? {
            rewritten += sqlx::query(statement)
                .execute(&mut *connection)
                .await?
                .rows_affected();
        }
    }
    for (table, column) in CONTEXT_COLUMNS {
        if exists(connection, table).await? {
            rewritten += sqlx::query(&format!(
                r#"UPDATE public.{table} SET "{column}" = regexp_replace("{column}"::text,
                       '\mmastra__({RESERVED_CONTEXT_KEYS})\M', 'scarlett__\1', 'g')::jsonb
                   WHERE "{column}"::text LIKE '%mastra\_\_%'
                     AND "{column}"::text NOT LIKE '%scarlett\_\_%'"#
            ))
            .execute(&mut *connection)
            .await?
            .rows_affected();
        }
    }
    for (table, key) in [
        ("scarlett_messages", "id"),
        ("scarlett_response_members", "message_id"),
    ] {
        rewritten += messages(connection, table, key).await?;
    }
    Ok(rewritten)
}

async fn exists(connection: &mut PgConnection, table: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('public.' || $1::text) IS NOT NULL")
        .bind(table)
        .fetch_one(connection)
        .await
}

/// Message content is JSON in a text column. Rewriting it here and not as `jsonb` keeps the
/// order of keys in tool arguments, which models see.
async fn messages(
    connection: &mut PgConnection,
    table: &str,
    key: &str,
) -> Result<u64, sqlx::Error> {
    sqlx::query(&format!(
        "DECLARE stored_messages NO SCROLL CURSOR FOR
         SELECT {key}, content FROM public.{table} WHERE content LIKE '%\"mastra\"%'"
    ))
    .execute(&mut *connection)
    .await?;
    let update = format!(
        "UPDATE public.{table} m SET content = c.content
         FROM unnest($1::text[], $2::text[]) AS c(id, content) WHERE m.{key} = c.id"
    );
    let mut rewritten = 0;
    loop {
        let rows: Vec<(String, String)> = sqlx::query_as(FETCH_MESSAGES)
            .fetch_all(&mut *connection)
            .await?;
        if rows.is_empty() {
            break;
        }
        let (ids, contents): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .filter_map(|(id, content)| Some((id, message(&content)?)))
            .unzip();
        if !ids.is_empty() {
            rewritten += sqlx::query(&update)
                .bind(ids)
                .bind(contents)
                .execute(&mut *connection)
                .await?
                .rows_affected();
        }
    }
    sqlx::query("CLOSE stored_messages")
        .execute(connection)
        .await?;
    Ok(rewritten)
}

/// The rewritten content, or nothing when it holds no old key in a place the server wrote one.
/// The same key inside a tool's arguments or result belongs to the user and stays.
fn message(content: &str) -> Option<String> {
    let mut content: Value = serde_json::from_str(content).ok()?;
    let fields = content.as_object_mut()?;
    let mut changed = rename_in(fields, "metadata");
    changed |= rename_in(fields, "providerMetadata");
    if let Some(Value::Array(parts)) = fields.get_mut("parts") {
        for part in parts.iter_mut().filter_map(Value::as_object_mut) {
            changed |= rename_in(part, "providerMetadata");
        }
    }
    changed.then(|| content.to_string())
}

fn rename_in(parent: &mut Map<String, Value>, field: &str) -> bool {
    let Some(Value::Object(fields)) = parent.get_mut(field) else {
        return false;
    };
    if !fields.contains_key("scarlett") {
        let Some(old) = fields.shift_remove("mastra") else {
            return false;
        };
        fields.insert("scarlett".to_owned(), old);
        return true;
    }
    let Some(Value::Object(old)) = fields.get("mastra").cloned() else {
        return false;
    };
    let Some(Value::Object(new)) = fields.get_mut("scarlett") else {
        return false;
    };
    let before = new.len();
    for (key, value) in old {
        new.entry(key).or_insert(value);
    }
    new.len() != before
}
