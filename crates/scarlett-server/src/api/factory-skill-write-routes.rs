use std::cell::RefCell;
use std::collections::HashSet;

use axum::Extension;
use axum::body::{Body, to_bytes};
use axum::extract::{Path, Request, rejection::PathRejection};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::response::Response;
use saphyr_parser::{Event, Parser};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_attention_receipts::project_exists;
use super::factory_audit_write;
use super::factory_projects::is_uuid;
use super::factory_skill_originals::{OriginalRecord, discover_named_original, resolve_local_root};
use super::factory_skill_overrides_read::{
    UnsupportedFrontmatter, content_hash, set_origin, skill_entry, stamp, validate_skill_markdown,
};
use super::factory_skill_overrides_write::{self as storage, Scope, Write};
use super::factory_skill_write_validation::{self as validation, ValidationError};
use super::factory_skill_yaml::decode;
use super::{ProjectReads, native_json};

const LOCAL: &str = "local";
const BODY_LIMIT: usize = 4_718_592;
type Reply = (StatusCode, Value);

#[derive(Deserialize)]
pub(super) struct NamedPath {
    id: String,
    name: String,
}

#[derive(Debug, thiserror::Error)]
enum Error {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Disk(#[from] std::io::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    #[error("Invalid frontmatter")]
    Frontmatter(Option<String>),
}

impl From<UnsupportedFrontmatter> for Error {
    fn from(_: UnsupportedFrontmatter) -> Self {
        Error::Frontmatter(None)
    }
}

pub(super) async fn collection(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<String>, PathRejection>,
    request: Request,
) -> Response {
    let Ok(Path(project)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"Project not found"}),
            request.headers(),
        );
    };
    let (parts, body) = request.into_parts();
    let result = create(&storage.pool, &project, body, &parts.headers).await;
    finish(result, &parts.headers)
}

pub(super) async fn named(
    Extension(storage): Extension<ProjectReads>,
    path: Result<Path<NamedPath>, PathRejection>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let save = match parts.method {
        Method::PUT => Some(body),
        Method::DELETE => None,
        _ => {
            return native_json(
                StatusCode::METHOD_NOT_ALLOWED,
                json!({"error":"method not allowed"}),
                &parts.headers,
            );
        }
    };
    let Ok(Path(path)) = path else {
        return native_json(
            StatusCode::NOT_FOUND,
            json!({"error":"not_found", "message":"Skill not found."}),
            &parts.headers,
        );
    };
    let result = edit(&storage.pool, &path, save, &parts.headers).await;
    finish(result, &parts.headers)
}

async fn create(
    pool: &PgPool,
    project: &str,
    body: Body,
    headers: &HeaderMap,
) -> Result<Reply, Error> {
    if !is_uuid(project) || !has_project(pool, project).await? {
        return Ok(missing_project());
    }
    let input = match read_body(body).await {
        Ok(input) => input,
        Err(reply) => return Ok(reply),
    };
    let (name, content, mut entry) = match validation::create(&input) {
        Ok(payload) => payload,
        Err(error) => {
            let name = input.get("name").and_then(Value::as_str).unwrap_or("");
            let content = input.get("content").and_then(Value::as_str).unwrap_or("");
            return from_validation(error, name, content);
        }
    };
    let exists = || {
        (
            StatusCode::CONFLICT,
            json!({"error":"skill_exists", "message":format!("A skill named \"{name}\" already exists. Edit it instead.")}),
        )
    };
    if find_original(name).await?.is_some() {
        return Ok(exists());
    }
    let scope = scope(project, name);
    let Some(updated) = storage::write(pool, scope, content, Write::Create).await? else {
        return Ok(exists());
    };
    entry.insert("created".to_owned(), stamp(scope.actor, updated));
    audit(pool, scope, "factory.skill.created", json!({}), headers).await;
    Ok((StatusCode::CREATED, json!({"skill":entry})))
}

async fn edit(
    pool: &PgPool,
    path: &NamedPath,
    save: Option<Body>,
    headers: &HeaderMap,
) -> Result<Reply, Error> {
    if !is_uuid(&path.id) || !validation::valid_name(&path.name) {
        return Ok(missing_skill("Skill not found."));
    }
    if !has_project(pool, &path.id).await? {
        return Ok(missing_project());
    }
    let scope = scope(&path.id, &path.name);
    let original = find_original(scope.name).await?;
    let original = original.as_ref().map(OriginalRecord::as_original);
    let missing = || missing_skill(&format!("Skill \"{}\" not found.", scope.name));
    if original.is_none() && !storage::is_created(pool, scope).await? {
        return Ok(missing());
    }
    let Some(body) = save else {
        let skill = original
            .map(|entry| skill_entry(scope.name, entry.raw, Some(entry.origin), &decode))
            .transpose()?;
        if storage::delete(pool, scope).await? {
            let action = if original.is_some() {
                "factory.skill.reverted"
            } else {
                "factory.skill.deleted"
            };
            audit(pool, scope, action, json!({}), headers).await;
        }
        return Ok((StatusCode::OK, json!({"skill":skill})));
    };
    let input = match read_body(body).await {
        Ok(input) => input,
        Err(reply) => return Ok(reply),
    };
    let (content, mut entry) = match validation::save(&input, scope.name) {
        Ok(content) => content,
        Err(error) => {
            let content = input.get("content").and_then(Value::as_str).unwrap_or("");
            return from_validation(error, scope.name, content);
        }
    };
    set_origin(&mut entry, scope.name, original.map(|item| item.origin));
    let base_hash = original.map(|item| content_hash(item.raw));
    let command = base_hash
        .as_deref()
        .map_or(Write::UpdateCreated, |base_hash| Write::Edit { base_hash });
    let Some(updated) = storage::write(pool, scope, content, command).await? else {
        return Ok(missing());
    };
    let origin = if let Some(original) = original {
        entry.insert("edited".to_owned(), stamp(scope.actor, updated));
        entry.insert("originalChanged".to_owned(), Value::Bool(false));
        original.origin.as_str()
    } else {
        entry.insert("created".to_owned(), stamp(scope.actor, updated));
        "project"
    };
    audit(
        pool,
        scope,
        "factory.skill.updated",
        json!({"origin":origin}),
        headers,
    )
    .await;
    Ok((StatusCode::OK, json!({"skill":entry})))
}

async fn has_project(pool: &PgPool, project: &str) -> Result<bool, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    project_exists(&mut conn, LOCAL, project).await
}

fn scope<'a>(project: &'a str, name: &'a str) -> Scope<'a> {
    Scope {
        org: LOCAL,
        project,
        name,
        actor: LOCAL,
    }
}

async fn find_original(name: &str) -> Result<Option<OriginalRecord>, Error> {
    let name = name.to_owned();
    Ok(tokio::task::spawn_blocking(move || {
        let cwd = std::env::current_dir()?;
        let root = resolve_local_root(&cwd);
        discover_named_original(root.as_deref(), name)
    })
    .await??)
}

async fn read_body(body: Body) -> Result<Value, Reply> {
    let bytes = to_bytes(body, BODY_LIMIT).await.map_err(|_| {
        (
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({"error":"Request body too large"}),
        )
    })?;
    let utf8 = String::from_utf8_lossy(&bytes);
    serde_json::from_str(utf8.strip_prefix('\u{feff}').unwrap_or(&utf8)).map_err(|_| {
        (
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_request", "message":"Invalid JSON body."}),
        )
    })
}

async fn audit(
    pool: &PgPool,
    scope: Scope<'_>,
    action: &str,
    metadata: Value,
    headers: &HeaderMap,
) {
    let event = factory_audit_write::Event {
        org: scope.org,
        actor: scope.actor,
        project: scope.project,
        action,
        targets: json!([{"type":"skill", "id":scope.name}]),
        metadata,
    };
    if let Err(error) = factory_audit_write::record(pool, event, headers).await {
        tracing::error!("Native skill mutation audit failed: {error}");
    }
}

fn from_validation(error: ValidationError, name: &str, content: &str) -> Result<Reply, Error> {
    match error {
        ValidationError::Invalid(message) => Ok((
            StatusCode::BAD_REQUEST,
            json!({"error":"invalid_skill", "message":message}),
        )),
        ValidationError::Unsupported(_) => {
            Err(Error::Frontmatter(frontmatter_error(name, content)))
        }
    }
}

fn missing_project() -> Reply {
    (StatusCode::NOT_FOUND, json!({"error":"Project not found"}))
}

fn missing_skill(message: &str) -> Reply {
    (
        StatusCode::NOT_FOUND,
        json!({"error":"not_found", "message":message}),
    )
}

fn finish(result: Result<Reply, Error>, headers: &HeaderMap) -> Response {
    let (status, body) = match result {
        Ok(reply) => reply,
        Err(Error::Frontmatter(message)) => (
            StatusCode::BAD_REQUEST,
            json!({
                "error": "invalid_skill",
                "message": match message {
                    Some(message) => format!("Invalid frontmatter: {message}"),
                    None => "Invalid frontmatter".to_owned(),
                }
            }),
        ),
        Err(error) => {
            tracing::error!("Native skill mutation failed: {error}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({"error":"Internal Server Error"}),
            )
        }
    };
    native_json(status, body, headers)
}

fn line_starts(block: &str) -> Vec<usize> {
    let mut starts = vec![0usize];
    for (index, byte) in block.bytes().enumerate() {
        if byte == b'\n' {
            starts.push(index + 1);
        }
    }
    starts
}

fn line_pos(starts: &[usize], offset: usize) -> (usize, usize) {
    let mut index = 0;
    for (position, &start) in starts.iter().enumerate() {
        if start <= offset {
            index = position;
        } else {
            break;
        }
    }
    (index + 1, offset - starts[index] + 1)
}

fn char_slice(text: &str, start: usize, end: usize) -> String {
    text.chars()
        .skip(start)
        .take(end.saturating_sub(start))
        .collect()
}

fn decorate(block: &str, base: &str, offset: usize, offset_end: usize) -> String {
    let starts = line_starts(block);
    let (line, column) = line_pos(&starts, offset);
    let mut message = format!("{base} at line {line}, column {column}");
    let mut ci = (column - 1) as isize;

    let line_start = starts[line - 1];
    let line_end = starts.get(line).copied().unwrap_or(block.len());
    let mut line_str = block[line_start..line_end]
        .trim_end_matches(['\n', '\r'])
        .to_string();

    if ci >= 60 && line_str.chars().count() as isize > 80 {
        let char_count = line_str.chars().count() as isize;
        let trim_start = std::cmp::min(ci - 39, char_count - 79).max(0) as usize;
        line_str = format!(
            "…{}",
            char_slice(&line_str, trim_start, line_str.chars().count())
        );
        ci -= trim_start as isize - 1;
    }
    if line_str.chars().count() as isize > 80 {
        let count = line_str.chars().count();
        line_str = format!("{}…", char_slice(&line_str, 0, 79.min(count)));
    }
    let before = char_slice(&line_str, 0, ci.max(0) as usize);
    if line > 1 && before.chars().all(|c| c == ' ') {
        let prev_start = starts[line - 2];
        let prev_end = starts[line - 1];
        let mut previous = block[prev_start..prev_end].to_string();
        if previous.chars().count() > 80 {
            previous = format!("{}…\n", char_slice(&previous, 0, 79));
        }
        line_str = format!("{previous}{line_str}");
    }

    if line_str.chars().any(|c| c != ' ') {
        let (end_line, end_column) = line_pos(&starts, offset_end);
        let mut count: isize = 1;
        if end_line == line && end_column > column {
            count = std::cmp::max(1, std::cmp::min((end_column - column) as isize, 80 - ci));
        }
        let spaces = " ".repeat(ci.max(0) as usize);
        let carets = "^".repeat(count.max(1) as usize);
        message = format!("{message}:\n\n{line_str}\n{spaces}{carets}\n");
    }
    message
}

struct Frame {
    is_flow: bool,
    is_map: bool,
    expect_key: bool,
    seen: HashSet<String>,
}

fn yaml_frontmatter_error(block: &str) -> Option<String> {
    let len = block.len();
    let starts = line_starts(block);
    let mut stack: Vec<Frame> = Vec::new();
    let mut last_scalar_start = 0usize;
    let mut parser = Parser::new_from_str(block);

    while let Some(result) = parser.next_event() {
        match result {
            Err(error) => {
                let index = error.marker().index();
                let info = error.info().to_string();
                return Some(match stack.iter().rposition(|frame| frame.is_flow) {
                    Some(position) => {
                        let frame = &stack[position];
                        let (name, expected) = if frame.is_map {
                            ("Flow map", '}')
                        } else {
                            ("Flow sequence", ']')
                        };
                        let at_root = position == 0;
                        let offset = if index == len {
                            len
                        } else {
                            starts[line_pos(&starts, index).0 - 1]
                        };
                        let base = if at_root {
                            format!("{name} must end with a {expected}")
                        } else {
                            format!(
                                "{name} in block collection must be sufficiently indented and end with a {expected}"
                            )
                        };
                        decorate(block, &base, offset, offset + 1)
                    }
                    None => {
                        if info.contains("quoted scalar") {
                            let quote = block
                                .as_bytes()
                                .get(index.min(len.saturating_sub(1)))
                                .map(|byte| *byte as char)
                                .unwrap_or('"');
                            decorate(
                                block,
                                &format!("Missing closing {quote}quote"),
                                len,
                                len + 1,
                            )
                        } else if info.contains("tabs disallowed") {
                            let offset = starts[line_pos(&starts, index).0 - 1];
                            decorate(
                                block,
                                "Tabs are not allowed as indentation",
                                offset,
                                offset + 1,
                            )
                        } else if info.contains("mapping values are not allowed") {
                            decorate(
                                block,
                                "Nested mappings are not allowed in compact mappings",
                                last_scalar_start,
                                last_scalar_start + 1,
                            )
                        } else {
                            let offset = if index == len {
                                len
                            } else {
                                starts[line_pos(&starts, index).0 - 1]
                            };
                            decorate(block, &info, offset, offset + 1)
                        }
                    }
                });
            }
            Ok((event, span)) => {
                let start = span.start.index();
                let end = span.end.index();
                match event {
                    Event::MappingStart(..) => {
                        stack.push(Frame {
                            is_flow: start != end,
                            is_map: true,
                            expect_key: true,
                            seen: HashSet::new(),
                        });
                    }
                    Event::SequenceStart(..) => {
                        stack.push(Frame {
                            is_flow: start != end,
                            is_map: false,
                            expect_key: false,
                            seen: HashSet::new(),
                        });
                    }
                    Event::MappingEnd | Event::SequenceEnd => {
                        stack.pop();
                        if let Some(frame) = stack.last_mut()
                            && frame.is_map
                        {
                            frame.expect_key = true;
                        }
                    }
                    Event::Scalar(value, ..) => {
                        last_scalar_start = start;
                        if let Some(frame) = stack.last_mut()
                            && frame.is_map
                        {
                            if frame.expect_key {
                                if frame.seen.contains(&value.to_string()) {
                                    return Some(decorate(
                                        block,
                                        "Map keys must be unique",
                                        start,
                                        start + 1,
                                    ));
                                }
                                frame.seen.insert(value.to_string());
                                frame.expect_key = false;
                            } else {
                                frame.expect_key = true;
                            }
                        }
                    }
                    Event::Alias(..) => {
                        if let Some(frame) = stack.last_mut()
                            && frame.is_map
                        {
                            frame.expect_key = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    None
}

fn frontmatter_error(name: &str, content: &str) -> Option<String> {
    let captured = RefCell::new(None);
    let decoder = |block: &str| {
        let decoded = decode(block);
        if decoded.is_none()
            && let Some(message) = yaml_frontmatter_error(block)
        {
            *captured.borrow_mut() = Some(message);
        }
        decoded
    };
    let _ = validate_skill_markdown(name, content, &decoder);
    captured.borrow().clone()
}

#[cfg(test)]
mod tests {
    use super::frontmatter_error;

    const REPLAY: &str = "---\nname: [unclosed\ndescription: invalid\n---\n# Body\n";
    const DUP: &str = "---\nname: a\nname: b\n---\n# Body\n";
    const INBLOCK_SEQ: &str = "---\nname: [a\n---\n# Body\n";
    const ROOT_SEQ: &str = "---\n[a, b\n---\n# Body\n";
    const ROOT_MAP: &str = "---\n{a: b\n---\n# Body\n";
    const INBLOCK_MAP: &str = "---\nname: {a: b\n---\n# Body\n";
    const INDENT_ROOT: &str = "---\n  [a, b\n---\n# Body\n";
    const BAD_QUOTE: &str = "---\nname: \"unclosed\n---\n# Body\n";
    const TAB: &str = "---\nname:\n\tdescription: b\n---\n# Body\n";
    const BAD_INDENT: &str = "---\nname: a\n  description: b\n---\n# Body\n";

    #[test]
    fn unclosed_flow_in_block_collection_reports_indentation_error() {
        assert_eq!(
            frontmatter_error("skill", REPLAY).as_deref(),
            Some(
                "Flow sequence in block collection must be sufficiently indented and end with a ] at line 3, column 1:\n\nname: [unclosed\ndescription: invalid\n^\n"
            )
        );
    }

    #[test]
    fn duplicate_map_key_reports_unique_error() {
        assert_eq!(
            frontmatter_error("skill", DUP).as_deref(),
            Some("Map keys must be unique at line 3, column 1:\n\nname: a\nname: b\n^\n")
        );
    }

    #[test]
    fn unclosed_flow_sequence_in_block_collection() {
        assert_eq!(
            frontmatter_error("skill", INBLOCK_SEQ).as_deref(),
            Some(
                "Flow sequence in block collection must be sufficiently indented and end with a ] at line 2, column 9:\n\nname: [a\n        ^\n"
            )
        );
    }

    #[test]
    fn unclosed_flow_sequence_at_root() {
        assert_eq!(
            frontmatter_error("skill", ROOT_SEQ).as_deref(),
            Some("Flow sequence must end with a ] at line 2, column 6:\n\n[a, b\n     ^\n")
        );
    }

    #[test]
    fn unclosed_flow_map_at_root() {
        assert_eq!(
            frontmatter_error("skill", ROOT_MAP).as_deref(),
            Some("Flow map must end with a } at line 2, column 6:\n\n{a: b\n     ^\n")
        );
    }

    #[test]
    fn unclosed_flow_map_in_block_collection() {
        assert_eq!(
            frontmatter_error("skill", INBLOCK_MAP).as_deref(),
            Some(
                "Flow map in block collection must be sufficiently indented and end with a } at line 2, column 12:\n\nname: {a: b\n           ^\n"
            )
        );
    }

    #[test]
    fn indented_unclosed_flow_at_root() {
        assert_eq!(
            frontmatter_error("skill", INDENT_ROOT).as_deref(),
            Some("Flow sequence must end with a ] at line 2, column 8:\n\n  [a, b\n       ^\n")
        );
    }

    #[test]
    fn unclosed_double_quoted_scalar() {
        assert_eq!(
            frontmatter_error("skill", BAD_QUOTE).as_deref(),
            Some(
                "Missing closing \"quote at line 2, column 16:\n\nname: \"unclosed\n               ^\n"
            )
        );
    }

    #[test]
    fn tab_as_indentation() {
        assert_eq!(
            frontmatter_error("skill", TAB).as_deref(),
            Some(
                "Tabs are not allowed as indentation at line 3, column 1:\n\nname:\n\tdescription: b\n^\n"
            )
        );
    }

    #[test]
    fn nested_mapping_in_compact_mapping() {
        assert_eq!(
            frontmatter_error("skill", BAD_INDENT).as_deref(),
            Some(
                "Nested mappings are not allowed in compact mappings at line 2, column 7:\n\nname: a\n      ^\n"
            )
        );
    }

    #[test]
    fn valid_frontmatter_has_no_error() {
        assert_eq!(
            frontmatter_error(
                "skill",
                "---\nname: skill\ndescription: A valid skill\n---\n# Body\n"
            ),
            None
        );
    }
}
