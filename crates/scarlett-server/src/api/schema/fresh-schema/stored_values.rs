//! Rewrites the JSON keys and string values that servers older than commit 492221dd4 stored
//! inside rows, and that the current code reads under another name.
//!
//! The caller holds an open transaction. Only rows with an old value are rewritten, and a row
//! that already has the new key keeps it.

use serde_json::{Map, Value};
use sqlx::PgConnection;

/// Values held in memory at a time. One message may be several megabytes.
const FETCH: &str = "FETCH FORWARD 50 FROM stored_values";

/// Each statement with the table it needs. Some tables exist only after a later startup step.
const STATEMENTS: [(&str, &str); 8] = [
    (
        "scarlett_threads",
        r#"UPDATE public.scarlett_threads SET metadata =
               CASE WHEN NOT metadata ? 'agent_api' THEN metadata
                    WHEN NOT metadata ? 'scarlett' THEN metadata - 'agent_api'
                        || jsonb_build_object('scarlett', metadata->'agent_api')
                    WHEN jsonb_typeof(metadata->'agent_api') = 'object'
                         AND jsonb_typeof(metadata->'scarlett') = 'object' THEN metadata
                        || jsonb_build_object('scarlett', (metadata->'agent_api') || (metadata->'scarlett'))
                    ELSE metadata END
               || CASE metadata->>'ownerId' WHEN 'agent-api-code' THEN '{"ownerId":"scarlett-code"}' ELSE '{}' END::jsonb
               || CASE metadata->>'createdBy' WHEN 'agent-api-code' THEN '{"createdBy":"scarlett-code"}' ELSE '{}' END::jsonb
           WHERE jsonb_typeof(metadata) = 'object'
             AND (metadata ? 'agent_api' OR metadata->>'ownerId' = 'agent-api-code'
                  OR metadata->>'createdBy' = 'agent-api-code')"#,
    ),
    (
        "scarlett_prompt_blocks",
        "UPDATE public.scarlett_prompt_blocks SET metadata = metadata - 'scarlett.resourceId'
             || jsonb_build_object('scarlett.resourceId', metadata->'scarlett.resourceId')
         WHERE jsonb_typeof(metadata) = 'object' AND metadata ? 'scarlett.resourceId'
           AND NOT metadata ? 'scarlett.resourceId'",
    ),
    (
        "scarlett_schedules",
        "UPDATE public.scarlett_schedules SET id = '__scarlett_notification_dispatch'
         WHERE id = '__scarlett_notification_dispatch' AND NOT EXISTS (
             SELECT 1 FROM public.scarlett_schedules WHERE id = '__scarlett_notification_dispatch')",
    ),
    (
        "scarlett_schedules",
        r#"UPDATE public.scarlett_schedules
           SET target = jsonb_set(target, '{workflowId}', '"__scarlett_notification_dispatcher"')
           WHERE target->>'workflowId' = '__scarlett_notification_dispatcher'"#,
    ),
    (
        "scarlett_observability_events",
        "UPDATE public.scarlett_observability_events SET payload = jsonb_set(payload, '{name}',
             to_jsonb(regexp_replace(payload->>'name', '^agent_api_', 'scarlett_')))
         WHERE kind = 'metric' AND payload->>'name' LIKE 'agent_api\\_model\\_%'",
    ),
    // A replay compares the stored step ids with the ones this server knows. Only the parts that
    // hold ids are touched: the rest of a run is its input and output.
    (
        "scarlett_workflow_runs",
        r#"UPDATE public.scarlett_workflow_runs SET header = header || (
               SELECT jsonb_object_agg(key, replace(value::text,
                   '"processor:agent_apicode-account-start-notice"',
                   '"processor:scarlettcode-account-start-notice"')::jsonb)
               FROM jsonb_each(header)
               WHERE key IN ('serializedStepGraph', 'stepExecutionPath', 'activeStepsPath'))
           WHERE workflow_name = 'code-agent-input-processor' AND header->'serializedStepGraph'
               @> '[{"step":{"id":"processor:agent_apicode-account-start-notice"}}]'"#,
    ),
    (
        "scarlett_workflow_snapshot",
        r#"UPDATE public.scarlett_workflow_snapshot SET snapshot = snapshot || (
               SELECT jsonb_object_agg(key, CASE key WHEN 'context' THEN
                   CASE WHEN value ? 'processor:agent_apicode-account-start-notice'
                        THEN value - 'processor:agent_apicode-account-start-notice' || jsonb_build_object(
                            'processor:scarlettcode-account-start-notice',
                            value->'processor:agent_apicode-account-start-notice')
                        ELSE value END
                   ELSE replace(value::text,
                       '"processor:agent_apicode-account-start-notice"',
                       '"processor:scarlettcode-account-start-notice"')::jsonb END)
               FROM jsonb_each(snapshot)
               WHERE key IN ('serializedStepGraph', 'stepExecutionPath', 'activeStepsPath', 'context'))
           WHERE workflow_name = 'code-agent-input-processor' AND snapshot->'serializedStepGraph'
               @> '[{"step":{"id":"processor:agent_apicode-account-start-notice"}}]'"#,
    ),
    (
        "scarlett_workflow_run_entries",
        "UPDATE public.scarlett_workflow_run_entries
         SET step_id = 'processor:scarlettcode-account-start-notice'
         WHERE workflow_name = 'code-agent-input-processor'
           AND step_id = 'processor:agent_apicode-account-start-notice'",
    ),
];

type Rename = fn(&mut Value) -> bool;

/// Where the server stores a request context, or a workflow graph that reads from one: table,
/// column, and the field of that column unless it is the whole value.
const CONTEXTS: [(&str, &str, Option<&str>, Rename); 9] = [
    ("scarlett_dataset_items", "requestContext", None, context),
    ("scarlett_dataset_run_jobs", "requestContext", None, context),
    (
        "scarlett_schedules",
        "target",
        Some("requestContext"),
        context,
    ),
    ("scarlett_workflow_definitions", "schedule", None, schedules),
    ("scarlett_workflow_definitions", "graph", None, graph),
    (
        "scarlett_workflow_runs",
        "header",
        Some("requestContext"),
        context,
    ),
    (
        "scarlett_workflow_runs",
        "header",
        Some("serializedStepGraph"),
        graph,
    ),
    (
        "scarlett_workflow_snapshot",
        "snapshot",
        Some("requestContext"),
        context,
    ),
    (
        "scarlett_workflow_snapshot",
        "snapshot",
        Some("serializedStepGraph"),
        graph,
    ),
];

const RESERVED_CONTEXT_KEYS: [&str; 16] = [
    "resourceId",
    "threadId",
    "scopes",
    "knowledgePrincipals",
    "user",
    "normalizedUser",
    "userPermissions",
    "userRoles",
    "authToken",
    "isStudio",
    "authMode",
    "inheritedMemory",
    "factoryMemorySettings",
    "durableSegments",
    "controllerRunBinding",
    "messageAuthor",
];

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
    for (table, column, field, rename) in CONTEXTS {
        if !exists(connection, table).await? {
            continue;
        }
        let (stored, updated) = match field {
            None => (format!(r#""{column}""#), "v.value::jsonb".to_owned()),
            Some(field) => (
                format!(r#""{column}"->'{field}'"#),
                format!(r#"jsonb_set("{column}", '{{{field}}}', v.value::jsonb)"#),
            ),
        };
        rewritten += rewrite(
            connection,
            &format!(
                "SELECT ctid::text, ({stored})::text FROM public.{table}
                 WHERE ({stored})::text LIKE '%agent_api\\_\\_%' FOR UPDATE"
            ),
            &format!(
                r#"UPDATE public.{table} t SET "{column}" = {updated}
                   FROM unnest($1::text[]::tid[], $2::text[]) AS v(id, value) WHERE t.ctid = v.id"#
            ),
            |text| {
                let mut value: Value = serde_json::from_str(text).ok()?;
                rename(&mut value).then(|| value.to_string())
            },
        )
        .await?;
    }
    // Message content is JSON in a text column. Rewriting it here and not as `jsonb` keeps the
    // order of keys in tool arguments, which models see.
    for (table, key) in [
        ("scarlett_messages", "id"),
        ("scarlett_response_members", "message_id"),
    ] {
        rewritten += rewrite(
            connection,
            &format!("SELECT {key}, content FROM public.{table} WHERE content LIKE '%\"agent_api\"%'"),
            &format!(
                "UPDATE public.{table} t SET content = v.value
                 FROM unnest($1::text[], $2::text[]) AS v(id, value) WHERE t.{key} = v.id"
            ),
            message,
        )
        .await?;
    }
    Ok(rewritten)
}

async fn exists(connection: &mut PgConnection, table: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar("SELECT to_regclass('public.' || $1::text) IS NOT NULL")
        .bind(table)
        .fetch_one(connection)
        .await
}

/// Passes each value that `select` finds through `convert` and stores those that it changed.
async fn rewrite(
    connection: &mut PgConnection,
    select: &str,
    update: &str,
    convert: impl Fn(&str) -> Option<String>,
) -> Result<u64, sqlx::Error> {
    sqlx::query(&format!(
        "DECLARE stored_values NO SCROLL CURSOR FOR {select}"
    ))
    .execute(&mut *connection)
    .await?;
    let mut rewritten = 0;
    loop {
        let rows: Vec<(String, String)> = sqlx::query_as(FETCH).fetch_all(&mut *connection).await?;
        if rows.is_empty() {
            break;
        }
        let (ids, values): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .filter_map(|(id, value)| Some((id, convert(&value)?)))
            .unzip();
        if !ids.is_empty() {
            rewritten += sqlx::query(update)
                .bind(ids)
                .bind(values)
                .execute(&mut *connection)
                .await?
                .rows_affected();
        }
    }
    sqlx::query("CLOSE stored_values")
        .execute(connection)
        .await?;
    Ok(rewritten)
}

/// The current form of a path into the request context that starts with a reserved name.
fn reserved(path: &str) -> Option<String> {
    let rest = path.strip_prefix("scarlett__")?;
    let name = rest.split('.').next()?;
    RESERVED_CONTEXT_KEYS
        .contains(&name)
        .then(|| format!("scarlett__{rest}"))
}

fn replace(value: Option<&mut Value>, new: impl Fn(&str) -> Option<String>) -> bool {
    let Some(Value::String(text)) = value else {
        return false;
    };
    let Some(new) = new(text) else {
        return false;
    };
    *text = new;
    true
}

/// Only the top level is the server's. Anything deeper came from the caller.
fn context(value: &mut Value) -> bool {
    let Some(fields) = value.as_object_mut() else {
        return false;
    };
    let renames: Vec<_> = fields
        .keys()
        .filter_map(|key| Some((key.clone(), reserved(key)?)))
        .filter(|(_, new)| !fields.contains_key(new))
        .collect();
    for (old, new) in &renames {
        if let Some(value) = fields.shift_remove(old) {
            fields.insert(new.clone(), value);
        }
    }
    !renames.is_empty()
}

/// A workflow has one schedule or a list of them.
fn schedules(value: &mut Value) -> bool {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |changed, item| schedules(item) | changed),
        Value::Object(fields) => fields.get_mut("requestContext").is_some_and(context),
        _ => false,
    }
}

/// Follows a graph the way the workflow engine does, so that ids, literals and schemas stay.
fn graph(value: &mut Value) -> bool {
    match value {
        Value::Array(entries) => entries
            .iter_mut()
            .fold(false, |changed, entry| graph(entry) | changed),
        Value::Object(entry) => {
            let mut changed = replace(entry.get_mut("mapConfig"), map_config);
            for nested in ["steps", "step"] {
                changed |= entry.get_mut(nested).is_some_and(graph);
            }
            for nested in ["predicates", "predicate"] {
                changed |= entry.get_mut(nested).is_some_and(predicate);
            }
            changed
        }
        _ => false,
    }
}

fn map_config(config: &str) -> Option<String> {
    let mut config: Value = serde_json::from_str(config).ok()?;
    let mut changed = false;
    for source in config.as_object_mut()?.values_mut() {
        // A source with a value is a literal, whatever else it looks like.
        if source.get("value").is_none() {
            changed |= replace(source.get_mut("requestContextPath"), reserved);
            changed |= replace(source.get_mut("template"), template);
        }
    }
    changed.then(|| config.to_string())
}

/// Text around the placeholders is the author's own.
fn template(text: &str) -> Option<String> {
    const OPEN: &str = "${requestContext.";
    let mut pieces = text.split(OPEN);
    let mut result = pieces.next()?.to_owned();
    let mut changed = false;
    for piece in pieces {
        result.push_str(OPEN);
        let renamed = piece
            .split_once('}')
            .and_then(|(path, rest)| Some(format!("{}}}{rest}", reserved(path)?)));
        changed |= renamed.is_some();
        result.push_str(renamed.as_deref().unwrap_or(piece));
    }
    changed.then_some(result)
}

/// A condition, one of its operands, or a list of conditions.
fn predicate(value: &mut Value) -> bool {
    match value {
        Value::Array(items) => items
            .iter_mut()
            .fold(false, |changed, item| predicate(item) | changed),
        Value::Object(fields) => {
            let mut changed = replace(fields.get_mut("path"), |path| {
                let path = path.strip_prefix("requestContext.")?;
                Some(format!("requestContext.{}", reserved(path)?))
            });
            for nested in ["args", "arg", "value", "left", "right"] {
                changed |= fields.get_mut(nested).is_some_and(predicate);
            }
            changed
        }
        _ => false,
    }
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
        let Some(old) = fields.shift_remove("agent_api") else {
            return false;
        };
        fields.insert("scarlett".to_owned(), old);
        return true;
    }
    let Some(Value::Object(old)) = fields.get("agent_api").cloned() else {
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
