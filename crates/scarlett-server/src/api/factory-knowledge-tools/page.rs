use serde_json::{Value, json};
use sqlx::{Postgres, Row, Transaction};
use uuid::Uuid;
use scarlett_runtime::knowledge_access::{CompiledScopes, KnowledgeRole};
use scarlett_runtime::knowledge_context::KnowledgeExecutionContext;
use super::{DbResult, Page, ToolError, activity, change, expected_version, load_page, materialize_scope, next_position, not_found, optional_text, provenance, require_role, resolve_page, scope_of, string_arg};

async fn page_tool(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let op = string_arg(args, "op")?.unwrap_or("");
    match op {
        "write" => page_write(transaction, context, scopes, principals, args).await,
        "move" => page_move(transaction, context, scopes, principals, args).await,
        "merge" => page_merge(transaction, context, scopes, principals, args).await,
        "delete" => page_delete(transaction, context, scopes, principals, args).await,
        _ => Err(ToolError::new(format!(
            "knowledge_page: unknown op \"{op}\"."
        ))),
    }
}

async fn page_write(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let reference = string_arg(args, "page")?;
    if let Some(reference) = reference {
        let page = resolve_page(
            transaction,
            context,
            scopes,
            principals,
            reference,
            Some(KnowledgeRole::Editor),
        )
        .await?;
        let home = scope_of(transaction, context, &page).await?;
        require_role(scopes, principals, &home, KnowledgeRole::Editor, "Editing a page")?;
        if page.is_scope
            && (args.get("name").is_some()
                || args.get("description").is_some()
                || args.get("schema").is_some()
                || args.get("type").is_some()
                || args.get("properties").is_some()
                || args.get("occurredAt").is_some())
        {
            return Err(ToolError::new(format!(
                "\"{reference}\" is a scope page; its name and description come from config, so only its body can be written."
            )));
        }
        let name = optional_text(args, "name")?;
        let description = optional_text(args, "description")?;
        let mut body = optional_text(args, "body")?;
        if args.get("range").is_some_and(|value| !value.is_null()) {
            body = Some(Some(apply_body_range(
                page.body.as_deref().unwrap_or(""),
                args.get("range").unwrap_or(&Value::Null),
                match &body {
                    Some(Some(replacement)) => replacement.clone(),
                    _ => {
                        return Err(ToolError::new(
                            "A ranged body edit needs a body replacement string.".into(),
                        ))
                    }
                },
            )?));
        }
        let schema = optional_text(args, "schema")?;
        let page_type = optional_text(args, "type")?;
        let properties = args.get("properties").cloned();
        let occurred_at = optional_text(args, "occurredAt")?;
        if name.is_none()
            && description.is_none()
            && body.is_none()
            && schema.is_none()
            && page_type.is_none()
            && properties.is_none()
            && occurred_at.is_none()
        {
            return Err(ToolError::new(
                "Editing a page needs at least one of name, description, body or occurredAt.",
            ));
        }
        if let Some(key) = string_arg(args, "key")?
            && page.key.as_deref() != Some(key)
        {
            return Err(ToolError::new(
                "Editing a page takes only its current parent and key, or neither; use op \"move\" to relocate it.",
            ));
        }
        let expected = expected_version(args, page.version)?;
        let provenance = provenance(context);
        let name = name.unwrap_or_else(|| Some(page.name.clone()));
        let description = description.unwrap_or_else(|| page.description.clone());
        let body = body.unwrap_or_else(|| page.body.clone());
        let schema = schema.unwrap_or_else(|| page.schema.clone());
        let page_type = page_type.unwrap_or_else(|| page.page_type.clone());
        let properties = properties.or_else(|| page.properties.clone());
        let occurred_at = match occurred_at {
            Some(Some(value)) => Some(value.parse::<jiff::Timestamp>().map_err(|_| {
                ToolError::new(format!("Invalid occurredAt: \"{value}\"."))
            })?),
            Some(None) => None,
            None => page.occurred_at,
        };
        let updated = sqlx::query(
            "UPDATE scarlett_knowledge_pages SET name=$5,description=$6,body=$7,schema=$8,type=$9,properties=$10,occurred_at=$11,version=version+1,updated_by=$12,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND version=$13 AND deleted_at IS NULL RETURNING *",
        )
        .bind(&context.org_id)
        .bind(context.project_id.to_string())
        .bind(&context.instance_key)
        .bind(&page.id)
        .bind(name)
        .bind(description)
        .bind(body)
        .bind(schema)
        .bind(page_type)
        .bind(properties)
        .bind(occurred_at)
        .bind(&provenance)
        .bind(expected)
        .fetch_optional(&mut **transaction)
        .await?;
        let Some(updated) = updated else {
            return Err(ToolError::new(format!(
                "Knowledge page version conflict: expected {expected}. Read the page again and retry."
            )));
        };
        let updated = Page::from_row(&updated)?;
        activity(
            transaction,
            context,
            "page-updated",
            &updated.scope_id,
            &updated.id,
            None,
            &provenance,
        )
        .await?;
        change(
            transaction,
            context,
            "page",
            "update",
            Some(&updated.id),
            Some(&updated.scope_id),
            None,
            None,
            None,
        )
        .await?;
        sync_body_links(transaction, context, &updated).await?;
        return Ok(json!({"page": updated.summary()}));
    }
    page_create(transaction, context, scopes, principals, args).await
}

fn apply_body_range(current: &str, range: &Value, replacement: String) -> DbResult<String> {
    let start = range
        .get("start")
        .and_then(Value::as_i64)
        .filter(|value| *value >= 1)
        .ok_or_else(|| ToolError::new("range.start must be a positive integer line number.".into()))?;
    let end = range
        .get("end")
        .and_then(Value::as_i64)
        .filter(|value| *value >= start)
        .ok_or_else(|| {
            ToolError::new("range.end must be an integer line number at or after range.start.".into())
        })?;
    let lines: Vec<&str> = if current.is_empty() {
        Vec::new()
    } else {
        current.split('\n').collect()
    };
    if end as usize > lines.len() {
        return Err(ToolError::new(format!(
            "Body range {start}-{end} is outside the current body of {} lines.",
            lines.len()
        )));
    }
    let mut out: Vec<String> = lines[..(start as usize - 1)].iter().map(|line| (*line).to_owned()).collect();
    out.push(replacement);
    out.extend(lines[end as usize..].iter().map(|line| (*line).to_owned()));
    Ok(out.join("\n"))
}

fn validate_key(key: &str) -> DbResult<()> {
    if key.is_empty() || key.contains('/') || key.contains('#') || key.contains('%') {
        return Err(ToolError::new(format!(
            "Invalid page key \"{key}\": a key is one segment without \"/\", \"#\" or \"%\" and is not empty."
        )));
    }
    Ok(())
}

async fn insert_page(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scope: &Page,
    parent: Option<&Page>,
    key: &str,
    name: &str,
    position: &str,
    args: &Value,
) -> DbResult<Page> {
    let id = Uuid::new_v4().to_string();
    let provenance = provenance(context);
    sqlx::query(
        "INSERT INTO scarlett_knowledge_pages (org_id,project_id,instance_key,id,scope_id,parent_id,is_scope,key,position,name,description,body,schema,type,properties,occurred_at,created_by,updated_by) VALUES ($1,$2,$3,$4,$5,$6,FALSE,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$16)",
    )
    .bind(&context.org_id)
    .bind(context.project_id.to_string())
    .bind(&context.instance_key)
    .bind(&id)
    .bind(&scope.id)
    .bind(parent.map(|p| &p.id))
    .bind(key)
    .bind(position)
    .bind(name)
    .bind(optional_text(args, "description")?.flatten())
    .bind(optional_text(args, "body")?.flatten())
    .bind(optional_text(args, "schema")?.flatten())
    .bind(optional_text(args, "type")?.flatten())
    .bind(args.get("properties").cloned())
    .bind(match optional_text(args, "occurredAt")? {
        Some(Some(v)) => Some(v.parse::<jiff::Timestamp>().map_err(|_| {
            ToolError::new(format!("Invalid occurredAt: \"{v}\"."))
        })?),
        _ => None,
    })
    .bind(&provenance)
    .execute(&mut **transaction)
    .await?;
    if let Some(seq) = args.get("sequence").filter(|v| !v.is_null()) {
        let order_by = string_arg(seq, "orderBy")?.unwrap_or("timeline");
        if !matches!(order_by, "timeline" | "position") {
            return Err(ToolError::new("sequence.orderBy must be \"timeline\" or \"position\".".into()));
        }
        sqlx::query("INSERT INTO scarlett_knowledge_sequences (org_id,project_id,instance_key,page_id,order_by,item_schema) VALUES ($1,$2,$3,$4,$5,$6)")
            .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key)
            .bind(&id).bind(order_by).bind(seq.get("itemSchema").cloned()).execute(&mut **transaction).await?;
    }
    activity(transaction, context, "page-created", &scope.id, &id, None, &provenance).await?;
    change(transaction, context, "page", "create", Some(&id), Some(&scope.id), None, None, None).await?;
    load_page(transaction, context, &id).await?.ok_or_else(|| not_found(&id))
}

async fn page_create(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let name = string_arg(args, "name")?.ok_or_else(|| ToolError::new("Creating a page needs name.".into()))?;
    let scope_address = string_arg(args, "scope")?.ok_or_else(|| ToolError::new("Creating a page needs scope.".into()))?;
    let scope = materialize_scope(transaction, context, scopes, principals, scope_address, KnowledgeRole::Editor, "Creating a page").await?;
    let parent = match string_arg(args, "parent")? {
        Some(reference) => Some(resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Viewer)).await?),
        None => None,
    };
    if let Some(parent) = &parent {
        if parent.scope_id != scope.id {
            return Err(ToolError::new("parent belongs to a different scope.".into()));
        }
    }
    let segments: Vec<&str> = name.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return Err(ToolError::new("Creating a page needs name.".into()));
    }
    let mut current_parent = parent.clone();
    let mut created_parents: Vec<String> = Vec::new();
    for segment in &segments[..segments.len() - 1] {
        let existing = sqlx::query("SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 AND key=$5 AND deleted_at IS NULL AND merged_into IS NULL")
            .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key)
            .bind(current_parent.as_ref().map(|p| &p.id)).bind(segment).fetch_optional(&mut **transaction).await?;
        if let Some(row) = existing {
            current_parent = Some(Page::from_row(&row)?);
        } else {
            validate_key(segment)?;
            let position = next_position(transaction, context, current_parent.as_ref().map(|p| &p.id).unwrap_or(&scope.id), None, None).await?;
            let created = insert_page(transaction, context, &scope, current_parent.as_ref(), segment, segment, &position, &json!({})).await?;
            created_parents.push(created.id.clone());
            current_parent = Some(created);
        }
    }
    let leaf = segments[segments.len() - 1];
    let key = match string_arg(args, "key")? {
        Some(k) => k,
        None => leaf,
    };
    validate_key(key)?;
    let position = next_position(transaction, context, current_parent.as_ref().map(|p| &p.id).unwrap_or(&scope.id), string_arg(args, "before")?, string_arg(args, "after")?).await?;
    let created = insert_page(transaction, context, &scope, current_parent.as_ref(), key, leaf, &position, args).await?;
    sync_body_links(transaction, context, &created).await?;
    let mut out = json!({"page": created.summary()});
    if !created_parents.is_empty() {
        out["createdParents"] = json!(created_parents);
    }
    Ok(out)
}

async fn page_move(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let reference = string_arg(args, "page")?.ok_or_else(|| ToolError::new("op \"move\" needs page.".into()))?;
    let page = resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Editor)).await?;
    if page.is_scope || page.declaration.is_some() {
        return Err(ToolError::new(format!("\"{reference}\" is a scope or declared page and cannot be moved.")));
    }
    let expected = expected_version(args, page.version)?;
    let dest_scope_address = string_arg(args, "scope")?;
    let dest_scope = match dest_scope_address {
        Some(address) => materialize_scope(transaction, context, scopes, principals, address, KnowledgeRole::Editor, "Moving a page").await?,
        None => scope_of(transaction, context, &page).await?,
    };
    let new_parent = match string_arg(args, "parent")? {
        Some(reference) => Some(resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Editor)).await?),
        None => None,
    };
    if let Some(parent) = &new_parent {
        if parent.scope_id != dest_scope.id {
            return Err(ToolError::new("parent belongs to a different scope.".into()));
        }
        // Prevent cycles: new parent must not be the page or its descendant.
        let mut cursor = Some(parent.clone());
        while let Some(current) = cursor {
            if current.id == page.id {
                return Err(ToolError::new("A page cannot be moved under itself or one of its descendants.".into()));
            }
            cursor = match current.parent_id {
                Some(pid) => load_page(transaction, context, &pid).await?,
                None => None,
            };
        }
    }
    let parent_id = new_parent.as_ref().map(|p| &p.id);
    let position = next_position(transaction, context, parent_id.unwrap_or(&dest_scope.id), string_arg(args, "before")?, string_arg(args, "after")?).await?;
    let provenance = provenance(context);
    let updated = sqlx::query("UPDATE scarlett_knowledge_pages SET parent_id=$5,scope_id=$6,position=$7,version=version+1,updated_by=$8,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$4 AND version=$9 AND deleted_at IS NULL RETURNING *")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id)
        .bind(parent_id).bind(&dest_scope.id).bind(&position).bind(&provenance).bind(expected)
        .fetch_optional(&mut **transaction).await?;
    let Some(updated) = updated else {
        return Err(ToolError::new(format!("Knowledge page version conflict: expected {}. Read the page again and retry.", page.version)));
    };
    let updated = Page::from_row(&updated)?;
    if dest_scope.id != page.scope_id {
        sqlx::query("WITH RECURSIVE subtree(pages) AS (SELECT * FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND parent_id=$4 UNION ALL SELECT c.* FROM scarlett_knowledge_pages c JOIN subtree ON c.parent_id=subtree.id WHERE c.org_id=$1 AND c.project_id=$2 AND c.instance_key=$3) UPDATE scarlett_knowledge_pages p SET scope_id=$5 FROM subtree d WHERE p.id=d.id AND p.org_id=$1 AND p.project_id=$2 AND p.instance_key=$3")
            .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).bind(&dest_scope.id).execute(&mut **transaction).await?;
    }
    activity(transaction, context, "page-moved", &updated.scope_id, &updated.id, None, &provenance).await?;
    change(transaction, context, "page", "move", Some(&updated.id), Some(&updated.scope_id), Some(&page.scope_id), None, None).await?;
    Ok(json!({"page": updated.summary()}))
}

async fn page_merge(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let reference = string_arg(args, "page")?.ok_or_else(|| ToolError::new("op \"merge\" needs page.".into()))?;
    let into_ref = string_arg(args, "into")?.ok_or_else(|| ToolError::new("op \"merge\" needs into.".into()))?;
    let source = resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Editor)).await?;
    let target = resolve_page(transaction, context, scopes, principals, into_ref, Some(KnowledgeRole::Editor)).await?;
    if source.id == target.id {
        return Err(ToolError::new("A page cannot be merged into itself.".into()));
    }
    if source.is_scope || source.declaration.is_some() {
        return Err(ToolError::new(format!("\"{reference}\" is a scope or declared page and cannot be merged away.")));
    }
    let _ = expected_version(args, source.version)?;
    let provenance = provenance(context);
    sqlx::query("UPDATE scarlett_knowledge_pages SET merged_into=$4,deleted_at=now(),deleted_by=$5,version=version+1,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$6 AND version=$7")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&target.id).bind(&provenance.to_string()).bind(&source.id).bind(source.version).execute(&mut **transaction).await?;
    sqlx::query("UPDATE scarlett_knowledge_notes SET page_id=$4,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND page_id=$5 AND deleted_at IS NULL")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&target.id).bind(&source.id).execute(&mut **transaction).await?;
    sqlx::query("UPDATE scarlett_knowledge_pages SET version=version+1,updated_by=$4,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=$5")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&provenance).bind(&target.id).execute(&mut **transaction).await?;
    activity(transaction, context, "page-merged", &target.scope_id, &target.id, None, &provenance).await?;
    change(transaction, context, "page", "merge", Some(&target.id), Some(&target.scope_id), Some(&source.scope_id), None, None).await?;
    let updated = load_page(transaction, context, &target.id).await?.ok_or_else(|| not_found(into_ref))?;
    Ok(json!({"page": updated.summary(), "merged": source.id}))
}

async fn page_delete(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    scopes: &CompiledScopes,
    principals: &[String],
    args: &Value,
) -> DbResult<Value> {
    let reference = string_arg(args, "page")?.ok_or_else(|| ToolError::new("op \"delete\" needs page.".into()))?;
    let page = resolve_page(transaction, context, scopes, principals, reference, Some(KnowledgeRole::Owner)).await?;
    if page.is_scope || page.declaration.is_some() {
        return Err(ToolError::new(format!("\"{reference}\" is a scope or declared page and cannot be deleted.")));
    }
    let _ = expected_version(args, page.version)?;
    let with_children = args.get("withChildren").and_then(Value::as_bool).unwrap_or(false);
    let descendants: Vec<String> = sqlx::query("WITH RECURSIVE subtree(id) AS (SELECT $4 UNION ALL SELECT c.id FROM scarlett_knowledge_pages c JOIN subtree d ON c.parent_id=d.id WHERE c.org_id=$1 AND c.project_id=$2 AND c.instance_key=$3 AND c.deleted_at IS NULL AND c.merged_into IS NULL) SELECT id FROM subtree")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id)
        .fetch_all(&mut **transaction).await?.iter().map(|r| r.try_get::<String,_>("id").unwrap_or_default()).collect();
    if !with_children && descendants.len() > 1 {
        return Err(ToolError::new(format!("\"{reference}\" has {} child pages; pass withChildren and expectedPages to delete it with them.", descendants.len() - 1)));
    }
    if with_children {
        let expected = args.get("expectedPages").and_then(Value::as_i64).filter(|v| *v >= 1 && *v <= 10_000).ok_or_else(|| ToolError::new("withChildren needs expectedPages: how many pages you expect to delete, the page itself included.".into()))?;
        if expected as usize != descendants.len() {
            return Err(ToolError::new(format!("Expected {expected} pages to delete, found {}. Nothing was deleted.", descendants.len())));
        }
    }
    let provenance = provenance(context);
    sqlx::query("UPDATE scarlett_knowledge_pages SET deleted_at=now(),deleted_by=$4,version=version+1,updated_at=now() WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND id=ANY($5)")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&provenance.to_string()).bind(&descendants).execute(&mut **transaction).await?;
    activity(transaction, context, "page-deleted", &page.scope_id, &page.id, None, &provenance).await?;
    change(transaction, context, "page", "delete", Some(&page.id), Some(&page.scope_id), None, None, None).await?;
    Ok(json!({"deleted": page.id, "deletedPages": descendants}))
}

async fn sync_body_links(
    transaction: &mut Transaction<'_, Postgres>,
    context: &KnowledgeExecutionContext,
    page: &Page,
) -> DbResult<()> {
    sqlx::query("DELETE FROM scarlett_knowledge_links WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND source_page_id=$4 AND kind='body'")
        .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).execute(&mut **transaction).await?;
    let Some(body) = &page.body else { return Ok(()); };
    let mut seen = std::collections::BTreeSet::new();
    let mut rest = body.as_str();
    while let Some(start) = rest.find("[[" ) {
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else { break; };
        let key = &after[..end];
        rest = &after[end + 2..];
        if key.is_empty() || !seen.insert(key.to_owned()) { continue; }
        // Resolve a nearby key: sibling under the same parent, else any page in scope with that key.
        let row = sqlx::query("SELECT id FROM scarlett_knowledge_pages WHERE org_id=$1 AND project_id=$2 AND instance_key=$3 AND key=$4 AND scope_id=$5 AND deleted_at IS NULL AND merged_into IS NULL ORDER BY (parent_id=$6) DESC LIMIT 1")
            .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(key).bind(&page.scope_id).bind(&page.parent_id).fetch_optional(&mut **transaction).await?;
        if let Some(row) = row {
            let to_id: String = row.try_get("id").map_err(ToolError::from)?;
            if to_id != page.id {
                sqlx::query("INSERT INTO scarlett_knowledge_links (org_id,project_id,instance_key,source_page_id,kind,ref,to_page_id,count) VALUES ($1,$2,$3,$4,'body',$5,$6,1) ON CONFLICT DO NOTHING")
                    .bind(&context.org_id).bind(context.project_id.to_string()).bind(&context.instance_key).bind(&page.id).bind(key).bind(&to_id).execute(&mut **transaction).await?;
            }
        }
    }
    Ok(())
}

