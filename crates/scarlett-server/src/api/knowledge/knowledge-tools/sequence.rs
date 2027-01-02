use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;
use scarlett_runtime::knowledge_access::{CompiledScopes, KnowledgeRole};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use super::{DbResult, ToolError, change, not_found, position_between, provenance, resolve_page, string_arg};

pub(super) async fn sequence_tool(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let op = string_arg(args, "op")?.unwrap_or("");
    let reference = string_arg(args, "sequence")?.ok_or_else(|| ToolError::new(format!("op \"{op}\" needs sequence.")))?;
    let page = resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Contributor)).await?;
    let order_by: String = sqlx::query("SELECT order_by FROM scarlett_knowledge_sequences WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).fetch_optional(&mut **transaction).await?.map(|row| row.try_get("order_by").map_err(ToolError::from)).transpose()?.ok_or_else(|| ToolError::new(format!("\"{reference}\" is not a sequence page.")))?;
    match op {
        "append" => {
            let id = Uuid::new_v4().to_string();
            let external_id = string_arg(args, "externalId")?.unwrap_or(&id).to_owned();
            let occurred_at = match string_arg(args, "occurredAt")? {
                Some(v) => Some(v.parse::<chrono::DateTime<chrono::Utc>>().map_err(|_| ToolError::new(format!("Invalid occurredAt: \"{v}\".")))?),
                None => None,
            };
            let (occurred_at, position) = if order_by == "timeline" {
                (Some(occurred_at.unwrap_or_else(chrono::Utc::now)), None)
            } else {
                (
                    occurred_at,
                    Some(sequence_position(transaction, context, &page.id, string_arg(args, "position")?, occurred_at).await?),
                )
            };
            let provenance = provenance(context);
            sqlx::query("INSERT INTO scarlett_knowledge_sequence_items (org_id,project_id,instance_key,id,sequence_id,external_id,occurred_at,position,type,title,body,links,properties,written_by,page_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&id).bind(&page.id).bind(&external_id).bind(occurred_at).bind(position)
                .bind(string_arg(args, "type")?).bind(string_arg(args, "title")?).bind(string_arg(args, "body")?)
                .bind(args.get("links").cloned().unwrap_or_else(|| json!([]))).bind(args.get("properties").cloned())
                .bind(provenance.to_string()).bind(string_arg(args, "page")?.map(str::to_owned)).execute(&mut **transaction).await?;
            change(transaction, context, "sequence-item", "create", Some(&page.id), Some(&page.scope_id), None, None, Some(&id)).await?;
            Ok(json!({"item": {"id": id, "sequenceId": page.id, "externalId": external_id}}))
        }
        "edit" => {
            let item_id = string_arg(args, "item")?.ok_or_else(|| ToolError::new("op \"edit\" needs item."))?;
            let expected = args.get("expectedVersion").and_then(Value::as_i64);
            let current: i32 = sqlx::query("SELECT version FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5 AND deleted_at IS NULL")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).bind(item_id).fetch_optional(&mut **transaction).await?.and_then(|r| r.try_get::<i32,_>("version").ok()).ok_or_else(|| not_found(item_id))?;
            if let Some(expected) = expected {
                if i32::try_from(expected).map_or(true, |e| e != current) {
                    return Err(ToolError::new(format!("Knowledge sequence item version conflict: expected {expected}, found {current}. Read it again and retry.")));
                }
            }
            sqlx::query("UPDATE scarlett_knowledge_sequence_items SET title=COALESCE($4,title),body=COALESCE($5,body),type=COALESCE($6,type),links=COALESCE($7,links),properties=COALESCE($8,properties),version=version+1,edited_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$9 AND id=$10 AND deleted_at IS NULL")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key)
                .bind(string_arg(args, "title")?).bind(string_arg(args, "body")?).bind(string_arg(args, "type")?)
                .bind(args.get("links").cloned()).bind(args.get("properties").cloned()).bind(&page.id).bind(item_id).execute(&mut **transaction).await?;
            change(transaction, context, "sequence-item", "update", Some(&page.id), Some(&page.scope_id), None, None, Some(item_id)).await?;
            Ok(json!({"item": {"id": item_id, "sequenceId": page.id}}))
        }
        "remove" => {
            let item_id = string_arg(args, "item")?.ok_or_else(|| ToolError::new("op \"remove\" needs item."))?;
            let result = sqlx::query("UPDATE scarlett_knowledge_sequence_items SET deleted_at=now(),version=version+1 WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND id=$5 AND deleted_at IS NULL")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).bind(item_id).execute(&mut **transaction).await?;
            if result.rows_affected() == 0 {
                return Err(not_found(item_id));
            }
            change(transaction, context, "sequence-item", "delete", Some(&page.id), Some(&page.scope_id), None, None, Some(item_id)).await?;
            Ok(json!({"removed": item_id}))
        }
        _ => Err(ToolError::new(format!("knowledge_sequence: unknown op \"{op}\"."))),
    }
}

async fn sequence_position(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    sequence_id: &str,
    explicit: Option<&str>,
    occurred_at: Option<chrono::DateTime<chrono::Utc>>,
) -> DbResult<String> {
    if let Some(position) = explicit {
        return Ok(position.to_owned());
    }
    let position_of = |row: Option<sqlx::postgres::PgRow>| -> DbResult<Option<String>> {
        row.map(|row| row.try_get("position").map_err(ToolError::from)).transpose()
    };
    if let Some(when) = occurred_at {
        let before = position_of(
            sqlx::query("SELECT position FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND deleted_at IS NULL AND position IS NOT NULL AND occurred_at < $5 ORDER BY occurred_at DESC, position DESC, id DESC LIMIT 1")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(sequence_id).bind(when).fetch_optional(&mut **transaction).await?,
        )?;
        let after = position_of(
            sqlx::query("SELECT position FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND deleted_at IS NULL AND position IS NOT NULL AND occurred_at > $5 ORDER BY occurred_at ASC, position ASC, id ASC LIMIT 1")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(sequence_id).bind(when).fetch_optional(&mut **transaction).await?,
        )?;
        if before.is_some() || after.is_some() {
            return position_between(before.as_deref(), after.as_deref());
        }
    }
    let last = position_of(
        sqlx::query("SELECT position FROM scarlett_knowledge_sequence_items WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND sequence_id=$4 AND deleted_at IS NULL AND position IS NOT NULL ORDER BY position DESC, id DESC LIMIT 1")
            .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(sequence_id).fetch_optional(&mut **transaction).await?,
    )?;
    position_between(last.as_deref(), None)
}

