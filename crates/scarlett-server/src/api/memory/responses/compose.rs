use std::collections::{HashMap, HashSet};

use axum::http::Extensions;
use serde_json::Value;
use sqlx::{Executor, PgPool, Postgres};

use super::super::conversations::ConversationScope;

#[path = "compose_context.rs"]
mod context;
use context::{Context, rules_match};

pub(in super::super) const SCOPE_KEY: &str = "scarlett.resourceId";
pub(super) const LOCAL_SCOPE: &str = "local";
const MAX_BLOCKS: usize = 128;
const MAX_ID_BYTES: usize = 256;
const MAX_SNAPSHOT_BYTES: i32 = 65_536;
const MAX_INSTRUCTIONS_BYTES: usize = 1_048_576;
const MAX_OUTPUT_BYTES: usize = 131_072;

#[derive(Debug, thiserror::Error)]
pub(in super::super) enum Error {
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
    #[error(
        "Unable to verify referenced prompt blocks: {0}. Resolve these references and try again."
    )]
    Missing(String),
    #[error(
        "Unable to use unpublished referenced prompt blocks: {0}. Publish these prompt blocks and try again."
    )]
    Unpublished(String),
    #[error("Invalid prompt block rules")]
    InvalidRules,
    #[error("Invalid prompt block requestContext: expected an object")]
    InvalidContext,
    #[error("Prompt block composition exceeds the native execution budget")]
    Limit,
}

pub(in super::super) struct Inputs<'a> {
    pub scope: &'a str,
    pub organization: &'a str,
    pub project: &'a str,
    pub body: Option<&'a Value>,
    pub query: Option<&'a str>,
}

pub(in super::super) fn resource(extensions: &Extensions) -> Option<&str> {
    extensions
        .get::<ConversationScope>()
        .map(|scope| scope.0.as_str())
        .filter(|scope| !scope.is_empty())
}

pub(in super::super) fn scope(extensions: &Extensions) -> &str {
    resource(extensions).unwrap_or(LOCAL_SCOPE)
}

pub(in super::super) fn validate_request_context(
    schema: &Value,
    body: Option<&Value>,
    query: Option<&str>,
) -> Result<(), Vec<Value>> {
    if schema.is_null() {
        return Ok(());
    }
    let context = Context::new(body, query).map_err(|error| {
        vec![serde_json::json!({"field":"requestContext","message":error.to_string()})]
    })?;
    let issues = crate::units::json_schema::request_context_issues(&context.effective(body), schema);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

pub(in super::super) async fn resolve(
    pool: &PgPool,
    instructions: &mut Value,
    inputs: Inputs<'_>,
) -> Result<(), Error> {
    let parsed;
    let blocks: &[Value] = match instructions {
        Value::Array(blocks) => blocks,
        Value::String(raw) if raw.trim_start().starts_with('[') => {
            if raw.len() > MAX_INSTRUCTIONS_BYTES {
                return Err(Error::Limit);
            }
            let Ok(Value::Array(blocks)) = serde_json::from_str(raw) else {
                return Ok(());
            };
            parsed = blocks;
            &parsed
        }
        _ => return Ok(()),
    };
    if blocks.len() > MAX_BLOCKS {
        return Err(Error::Limit);
    }
    let ids = references(blocks)?;
    // Keep the !Send rule-work counter out of the future suspended by this lookup.
    let context = Context::new(inputs.body, inputs.query)?;
    let published = load_published(
        pool,
        &ids,
        inputs.scope,
        Some(inputs.organization),
        Some(inputs.project),
    )
    .await?;
    let mut output = String::new();
    let mut part = String::new();
    for block in blocks {
        part.clear();
        append_block(&mut part, block, &published, &context)?;
        if !part.is_empty() {
            if !output.is_empty() {
                push(&mut output, "\n\n")?;
            }
            push(&mut output, &part)?;
        }
    }
    *instructions = Value::String(output);
    Ok(())
}

fn reference_id(block: &Value) -> Option<&str> {
    block
        .get("id")
        .and_then(Value::as_str)
        .map(context::js_trim)
        .filter(|id| !id.is_empty())
}

fn references(blocks: &[Value]) -> Result<Vec<&str>, Error> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for id in blocks
        .iter()
        .filter(|block| block["type"] == "prompt_block_ref")
        .filter_map(reference_id)
    {
        if id.len() > MAX_ID_BYTES {
            return Err(Error::Limit);
        }
        if seen.insert(id) {
            ids.push(id);
        }
    }
    Ok(ids)
}

#[derive(sqlx::FromRow)]
struct Snapshot {
    id: String,
    status: Option<String>,
    version: Option<String>,
    content: Option<String>,
    rules: Option<Value>,
    rules_oversize: bool,
}

pub(in super::super) async fn check_references(
    db: impl Executor<'_, Database = Postgres>,
    blocks: &[Value],
    scope: &str,
    organization: Option<&str>,
    project: Option<&str>,
) -> Result<(), Error> {
    load_published(db, &references(blocks)?, scope, organization, project)
        .await
        .map(drop)
}

async fn load_published(
    db: impl Executor<'_, Database = Postgres>,
    ids: &[&str],
    scope: &str,
    organization: Option<&str>,
    project: Option<&str>,
) -> Result<HashMap<String, Published>, Error> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query_as::<_, Snapshot>(
        r#"
        SELECT requested.id, p.status, v.id AS version,
               CASE WHEN octet_length(v.content) <= $4 THEN v.content END AS content,
               CASE WHEN octet_length(v.rules::text) <= $4 THEN v.rules END AS rules,
               COALESCE(octet_length(v.rules::text) > $4, false) AS rules_oversize
          FROM unnest($1::text[]) WITH ORDINALITY AS requested(id, ord)
          LEFT JOIN scarlett_prompt_blocks p
            ON p.id = requested.id AND p.metadata -> $2::text = to_jsonb($3::text)
           AND p."organizationId" IS NOT DISTINCT FROM $5
           AND p."projectId" IS NOT DISTINCT FROM $6
          LEFT JOIN scarlett_prompt_block_versions v
            ON p.status = 'published' AND p."activeVersionId" <> ''
           AND v.id = p."activeVersionId" AND v."blockId" = p.id
         ORDER BY requested.ord
        "#,
    )
    .bind(ids)
    .bind(SCOPE_KEY)
    .bind(scope)
    .bind(MAX_SNAPSHOT_BYTES)
    .bind(organization)
    .bind(project)
    .fetch_all(db)
    .await?;
    let unresolved = absent_ids(&rows, |row| row.status.is_none());
    if !unresolved.is_empty() {
        return Err(Error::Missing(unresolved.join(", ")));
    }
    let unpublished = absent_ids(&rows, |row| row.version.is_none());
    if !unpublished.is_empty() {
        return Err(Error::Unpublished(unpublished.join(", ")));
    }
    rows.into_iter()
        .map(|row| {
            let content = row
                .content
                .filter(|_| !row.rules_oversize)
                .ok_or(Error::Limit)?;
            Ok((
                row.id,
                Published {
                    content,
                    rules: row.rules,
                },
            ))
        })
        .collect()
}

fn absent_ids(rows: &[Snapshot], test: impl Fn(&Snapshot) -> bool) -> Vec<&str> {
    rows.iter()
        .filter(|row| test(row))
        .map(|row| row.id.as_str())
        .collect()
}

struct Published {
    content: String,
    rules: Option<Value>,
}

fn append_block(
    output: &mut String,
    block: &Value,
    published: &HashMap<String, Published>,
    context: &Context<'_>,
) -> Result<(), Error> {
    match block.get("type").and_then(Value::as_str) {
        Some("prompt_block_ref") => {
            if let Some(row) = reference_id(block).and_then(|id| published.get(id)) {
                let active_matches = rules_match(row.rules.as_ref(), context)?;
                if rules_match(block.get("rules"), context)? && active_matches {
                    render(output, &row.content, context)?;
                }
            }
        }
        Some("prompt_block") => {
            if rules_match(block.get("rules"), context)?
                && let Some(template) = block["content"].as_str()
            {
                render(output, template, context)?;
            }
        }
        Some("text") => push(output, block["content"].as_str().unwrap_or(""))?,
        None => push(
            output,
            block
                .as_str()
                .or_else(|| block["content"].as_str())
                .unwrap_or(""),
        )?,
        _ => (),
    }
    Ok(())
}

fn render(output: &mut String, mut template: &str, context: &Context<'_>) -> Result<(), Error> {
    while let Some((literal, rest)) = template.split_once("{{") {
        let Some((key, remaining)) = rest.split_once("}}") else {
            break;
        };
        push(output, literal)?;
        match context.template(context::js_trim(key)) {
            None | Some(Value::Null) => (),
            Some(Value::String(text)) => push(output, text)?,
            Some(other) => push(output, &other.to_string())?,
        }
        template = remaining;
    }
    push(output, template)
}

fn push(output: &mut String, text: &str) -> Result<(), Error> {
    if text.len() > MAX_OUTPUT_BYTES.saturating_sub(output.len()) {
        return Err(Error::Limit);
    }
    output.push_str(text);
    Ok(())
}
