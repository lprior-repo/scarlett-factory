use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;
use scarlett_runtime::knowledge_access::{CompiledScopes, KnowledgeRole};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use super::{DbResult, Note, ToolError, activity, change, not_found, provenance, resolve_page, string_arg};

async fn load_note(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    id: &str,
) -> DbResult<Option<Note>> {
    let row = sqlx::query("SELECT * FROM scarlett_knowledge_notes WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND deleted_at IS NULL")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(id).fetch_optional(&mut **transaction).await?;
    row.as_ref().map(Note::from_row).transpose()
}

async fn note_tool(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let op = string_arg(args, "op")?.unwrap_or("");
    match op {
        "add" => {
            let reference = string_arg(args, "page")?.ok_or_else(|| ToolError::new("Adding a note needs page and text.".into()))?;
            let text = string_arg(args, "text")?.ok_or_else(|| ToolError::new("Adding a note needs page and text.".into()))?;
            let page = resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Contributor)).await?;
            let when = match string_arg(args, "when")? {
                Some(v) => Some(v.parse::<jiff::Timestamp>().map_err(|_| ToolError::new(format!("Invalid when: \"{v}\".")))?),
                None => None,
            };
            let stamps: Vec<String> = args.get("stamps").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            let mentions: Vec<String> = args.get("mentions").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            let id = Uuid::new_v4().to_string();
            let provenance = provenance(context);
            sqlx::query("INSERT INTO scarlett_knowledge_notes (org_id,project_id,instance_key,id,page_id,text,when_at,stamp_scope_ids,mentions,provenance) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&id).bind(&page.id).bind(text).bind(when).bind(&stamps).bind(&mentions).bind(&provenance).execute(&mut **transaction).await?;
            activity(transaction, context, "note-added", &page.scope_id, &page.id, Some(&id), &provenance).await?;
            change(transaction, context, "note", "create", Some(&page.id), Some(&page.scope_id), None, Some(&id), None).await?;
            let note = load_note(transaction, context, &id).await?.ok_or_else(|| not_found(&id))?;
            Ok(json!({"note": note.summary()}))
        }
        "restamp" => {
            let id = string_arg(args, "note")?.ok_or_else(|| ToolError::new("op \"restamp\" needs note.".into()))?;
            let note = load_note(transaction, context, id).await?.ok_or_else(|| not_found(id))?;
            let page = resolve_page(transaction, context, scopes, principals, &note.page_id, Some(KnowledgeRole::Contributor)).await?;
            let stamps: Vec<String> = args.get("stamps").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
            let provenance = provenance(context);
            sqlx::query("UPDATE scarlett_knowledge_notes SET stamp_scope_ids=$4,version=version+1,provenance=$5,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$6")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&stamps).bind(&provenance).bind(&note.id).execute(&mut **transaction).await?;
            activity(transaction, context, "note-restamped", &page.scope_id, &page.id, Some(&note.id), &provenance).await?;
            let updated = load_note(transaction, context, &note.id).await?.ok_or_else(|| not_found(id))?;
            Ok(json!({"note": updated.summary(), "page": page.id}))
        }
        "remove" => {
            let id = string_arg(args, "note")?.ok_or_else(|| ToolError::new("op \"remove\" needs note.".into()))?;
            let note = load_note(transaction, context, id).await?.ok_or_else(|| not_found(id))?;
            let page = resolve_page(transaction, context, scopes, principals, &note.page_id, Some(KnowledgeRole::Contributor)).await?;
            sqlx::query("UPDATE scarlett_knowledge_notes SET deleted_at=now(),deleted_by=$4,version=version+1,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$5")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(context.agent_id.clone().unwrap_or_default()).bind(&note.id).execute(&mut **transaction).await?;
            change(transaction, context, "note", "delete", Some(&page.id), Some(&page.scope_id), None, Some(&note.id), None).await?;
            Ok(json!({"removed": note.id}))
        }
        _ => Err(ToolError::new(format!("knowledge_note: unknown op \"{op}\"."))),
    }
}

