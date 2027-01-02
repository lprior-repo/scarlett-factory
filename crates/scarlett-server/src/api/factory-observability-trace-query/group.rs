use super::super::factory_scarlett_api_observability::QUERY_BODY_LIMIT;
use super::super::observability_scope::ObservabilityScope;
use super::super::observability_traces::completed_current_roots_where;
use super::cursor::encode_group_cursor;
use super::sql::compile_root;
use super::{MAX_TRACE_BYTES, Plan, TracePage};
use serde_json::{Value, json};

pub(super) fn build_group_sql(plan: &Plan, scope: &ObservabilityScope) -> (String, Vec<Value>) {
    let mut binds: Vec<Value> = Vec::new();
    let mut idx = 3usize;
    let mut where_conj = String::new();
    if let Some(planned) = &plan.planned {
        let compiled = compile_root(planned, "c", &mut idx, &mut binds, scope);
        if !compiled.is_empty() {
            where_conj = format!("      AND ({compiled})");
        }
    }
    let mut keyset = String::new();
    if let Some(thread_id) = &plan.cursor_thread {
        let placeholder = format!("${idx}");
        binds.push(Value::String(thread_id.clone()));
        idx += 1;
        keyset = format!("      AND c.\"threadId\" > {placeholder}");
    }
    let limit_idx = idx;
    let roots = completed_current_roots_where(scope);
    let sql = format!(
        r#"WITH keys AS MATERIALIZED (
    SELECT c."threadId"
    FROM public.scarlett_ai_spans c
    WHERE {roots}
      AND c."threadId" IS NOT NULL
{where_conj}
{keyset}
    GROUP BY c."threadId"
    ORDER BY c."threadId" ASC
    LIMIT ${limit_idx}::bigint
), page AS (
    SELECT "threadId", row_number() OVER (ORDER BY "threadId" ASC) AS position FROM keys
)
SELECT position = ${limit_idx}::bigint AS lookahead,
       CASE WHEN position < ${limit_idx}::bigint AND octet_length("threadId") <= {MAX_TRACE_BYTES}
            THEN "threadId" END AS thread_id
FROM page ORDER BY position"#
    );
    (sql, binds)
}

pub(super) fn render_groups(page: TracePage, binding: &str) -> Value {
    let next = page
        .rows
        .last()
        .filter(|_| page.has_more)
        .map(|id| encode_group_cursor(binding, id));
    let groups: Vec<Value> = page
        .rows
        .into_iter()
        .map(|thread_id| json!({"threadId": thread_id}))
        .collect();
    json!({"groups": groups, "page": {"next": next}})
}

pub(super) fn continuation_fits(root: Option<&Value>, token: &str) -> bool {
    let Some(mut followup) = root.cloned() else {
        return false;
    };
    let Some(obj) = followup.as_object_mut() else {
        return false;
    };
    let page = obj.entry("page".to_owned()).or_insert_with(|| json!({}));
    let Some(page) = page.as_object_mut() else {
        return false;
    };
    page.insert("after".to_owned(), json!(token));
    serde_json::to_vec(&followup).is_ok_and(|bytes| bytes.len() <= QUERY_BODY_LIMIT)
}
