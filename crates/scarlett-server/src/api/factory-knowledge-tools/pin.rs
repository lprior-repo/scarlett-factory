use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;
use scarlett_runtime::knowledge_access::{CompiledScopes, KnowledgeRole};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use super::{DbResult, Page, ToolError, load_scope_by_address, require_role, resolve_page, string_arg};

async fn pin_tool(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let op = string_arg(args, "op")?.unwrap_or("");
    let reference = string_arg(args, "page")?.ok_or_else(|| ToolError::new("knowledge_pin needs page.".into()))?;
    let audience: Vec<String> = args.get("audience").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
    if audience.is_empty() {
        return Err(ToolError::new("knowledge_pin needs a non-empty audience.".into()));
    }
    let page = resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Editor)).await?;
    for address in &audience {
        if let Some(existing) = load_scope_by_address(transaction, context, address).await? {
            require_role(scopes, principals, &existing, KnowledgeRole::Editor, "Pinning a page")?;
        } else {
            let matched = scopes.match_address(address).ok_or_else(|| ToolError::new(format!("Knowledge scope \"{address}\" does not match a declared scope type.")))?;
            let placeholder = Page {
                id: String::new(), scope_id: address.clone(), parent_id: None, is_scope: true,
                address: Some(address.clone()), declaration: Some(matched.declaration.clone()),
                key: None, position: "10".to_owned(), name: address.clone(), description: None,
                body: None, schema: None, page_type: None, properties: None, version: 1, occurred_at: None,
            };
            require_role(scopes, principals, &placeholder, KnowledgeRole::Editor, "Pinning a page")?;
        }
    }
    let kind = string_arg(args, "kind")?.unwrap_or("page");
    if !matches!(kind, "page" | "list") {
        return Err(ToolError::new("kind must be \"page\" or \"list\".".into()));
    }
    if let Some(depth) = args.get("depth").and_then(Value::as_i64) {
        if op != "pin" || kind != "list" || !(1..=10).contains(&depth) {
            return Err(ToolError::new("depth only goes with op \"pin\" and kind \"list\".".into()));
        }
    }
    match op {
        "pin" => {
            let id = Uuid::new_v4().to_string();
            sqlx::query("INSERT INTO scarlett_knowledge_pins (org_id,project_id,instance_key,id,page_id,kind,depth,audience,created_by) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (org_id,project_id,instance_key,page_id,kind) DO UPDATE SET depth=EXCLUDED.depth,audience=EXCLUDED.audience,updated_at=now()")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&id).bind(&page.id).bind(kind)
                .bind(args.get("depth").and_then(Value::as_i64).map(|d| i32::try_from(d).unwrap_or(1))).bind(&audience).bind(context.agent_id.clone().unwrap_or_default()).execute(&mut **transaction).await?;
            Ok(json!({"pinned": true, "page": page.id, "kind": kind, "audience": audience}))
        }
        "unpin" => {
            sqlx::query("DELETE FROM scarlett_knowledge_pins WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$4 AND kind=$5")
                .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).bind(kind).execute(&mut **transaction).await?;
            Ok(json!({"pinned": false, "page": page.id, "kind": kind}))
        }
        _ => Err(ToolError::new(format!("knowledge_pin: unknown op \"{op}\"."))),
    }
}

