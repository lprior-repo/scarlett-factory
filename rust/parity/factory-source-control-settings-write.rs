//! Database-only source-control repository settings writes.

use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

pub(super) enum Write {
    Saved(Value),
    NotFound,
}

pub(super) enum Lookup {
    Found(String),
    Conflict,
    NotFound,
}

pub(super) async fn lookup(
    pool: &PgPool,
    org_id: &str,
    repository_id: &str,
) -> Result<Lookup, sqlx::Error> {
    if !is_uuid(repository_id) {
        return Ok(Lookup::NotFound);
    }
    let matches = sqlx::query_scalar::<_, String>(
        "SELECT pr.id::text FROM factory_project_repositories pr \
         JOIN factory_project_source_control_connections c ON c.id::text = pr.connection_id \
         JOIN source_control_installations i ON i.id::text = c.installation_id \
         WHERE pr.id = $2::uuid AND i.org_id = $1 AND i.integration_id = c.integration_id \
           AND EXISTS (SELECT 1 FROM factory_projects p \
                       WHERE p.id::text = c.factory_project_id AND p.org_id = $1) \
         ORDER BY c.integration_id LIMIT 2",
    )
    .bind(org_id)
    .bind(repository_id)
    .fetch_all(pool)
    .await?;
    match matches.as_slice() {
        [] => Ok(Lookup::NotFound),
        [id] => Ok(Lookup::Found(id.clone())),
        _ => Ok(Lookup::Conflict),
    }
}

#[derive(Default)]
pub(super) struct Patch {
    pub setup_command: Option<Option<String>>,
    pub teardown_command: Option<Option<String>>,
}

pub(super) async fn update(
    pool: &PgPool,
    org_id: &str,
    repository_id: &str,
    patch: Patch,
) -> Result<Write, sqlx::Error> {
    let setup_command = patch.setup_command;
    let teardown_command = patch.teardown_command;
    let row = sqlx::query_as::<_, (Option<String>, Option<String>)>(
        "UPDATE factory_project_repositories pr \
         SET setup_command = CASE WHEN $3 THEN $4 ELSE pr.setup_command END, \
             teardown_command = CASE WHEN $5 THEN $6 ELSE pr.teardown_command END, \
             updated_at = now() \
         FROM factory_project_source_control_connections c, source_control_installations i \
         WHERE pr.id = $2::uuid AND c.id::text = pr.connection_id \
           AND i.id::text = c.installation_id AND i.org_id = $1 \
           AND i.integration_id = c.integration_id \
           AND EXISTS (SELECT 1 FROM factory_projects p \
                       WHERE p.id::text = c.factory_project_id AND p.org_id = $1) \
         RETURNING pr.setup_command, pr.teardown_command",
    )
    .bind(org_id)
    .bind(repository_id)
    .bind(setup_command.is_some())
    .bind(setup_command.flatten())
    .bind(teardown_command.is_some())
    .bind(teardown_command.flatten())
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or(Write::NotFound, |(setup, teardown)| {
        Write::Saved(json!({"setupCommand": setup, "teardownCommand": teardown}))
    }))
}

pub(super) fn parse_patch(body: Value) -> Result<Patch, String> {
    let Some(object) = body.as_object() else {
        return Err("Invalid JSON body".to_owned());
    };
    let setup_command = parse_command(object.get("setupCommand"), "setupCommand")?;
    let teardown_command = parse_command(object.get("teardownCommand"), "teardownCommand")?;
    Ok(Patch {
        setup_command,
        teardown_command,
    })
}

fn parse_command(value: Option<&Value>, key: &str) -> Result<Option<Option<String>>, String> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(None));
    }
    let Some(command) = value.as_str() else {
        return Err(format!("Invalid {key}"));
    };
    if command.encode_utf16().count() > 2_000 {
        return Err(format!("{key} too long (max 2000 characters)"));
    }
    if command.chars().any(is_disallowed_control) {
        return Err(format!("{key} contains control characters"));
    }
    Ok(Some(
        Some(
            command
                .trim_matches(|character: char| {
                    // JS `trim` strips WhiteSpace and LineTerminator but not U+0085.
                    (character.is_whitespace() && character != '\u{85}') || character == '\u{FEFF}'
                })
                .to_owned(),
        )
        .filter(|value| !value.is_empty()),
    ))
}

fn is_disallowed_control(character: char) -> bool {
    matches!(character, '\u{0000}'..='\u{0008}' | '\u{000B}'..='\u{000C}' | '\u{000E}'..='\u{001F}' | '\u{007F}')
}
