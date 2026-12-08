//! Project-scope read of the Factory skill catalog behind `GET /web/factory/skills?projectId=`:
//! the project's stored edits and created skills overlaid on the original SKILL.md records.
//! Reference: the shipped `@mastra/factory` `routes/skills.js` (`handleFactorySkillsList`),
//! `skills/catalog.js` (`listFactorySkills`, `originalSkillInfo`, `createdSkillInfo`,
//! `parseSkillMarkdown`, `hashSkillContent`), `storage/domains/skill-overrides/base.js`, and
//! `parseFrontmatter` / `validateSkillContent` from `@mastra/core`.
//!
//! Caller contract, outside this module: authenticate the request, resolve the organization,
//! reject a malformed `projectId` with 400, check the project exists (404 `Project not found`),
//! compute `canEdit`, and discover the original records on the skill mount (code > folder >
//! bundled). Decoder errors that need the original parser's diagnostics are delegated.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use super::factory_attention_cursor::iso_millis;

/// `FACTORY_SKILL_NAMES`: the built-in skills the pipeline invokes at each stage.
const FACTORY_SKILL_NAMES: [&str; 9] = [
    "configure-factory-rules",
    "factory-build",
    "factory-gitlab-rereview",
    "factory-gitlab-review",
    "factory-plan",
    "factory-rereview",
    "factory-review",
    "factory-self-review",
    "factory-triage",
];

/// Frontmatter keys `validateSkillMetadata` reads beyond `name` and `description`, in the
/// order `extractSkillFrontmatter` lists them.
const EXTRA_KEYS: [&str; 4] = ["license", "compatibility", "user-invocable", "metadata"];

const NAME_MAX: usize = 64;
const DESCRIPTION_MAX: usize = 1024;

const LIST_SQL: &str = "SELECT skill_name, content, base_hash, kind, updated_by, \
    updated_at::timestamptz AS updated_at FROM factory_skill_overrides \
    WHERE org_id = $1 AND factory_project_id = $2 ORDER BY skill_name ASC";

/// Decodes YAML frontmatter; `None` means the original parser is required.
type YamlDecoder<'a> = &'a dyn Fn(&str) -> Option<Value>;

#[derive(Debug, thiserror::Error)]
#[error("frontmatter syntax requires the original parser")]
pub(super) struct UnsupportedFrontmatter;

enum FrontmatterError {
    Invalid(String),
    Unsupported,
}

/// The `kind` column: `created` rows are skills the project authored; any other value is an edit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Created,
    Edit,
}

/// One `factory_skill_overrides` row, as `toRecord` maps it.
#[derive(Clone, Debug)]
pub(super) struct OverrideRow {
    pub(super) skill_name: String,
    pub(super) content: String,
    pub(super) base_hash: String,
    pub(super) kind: Kind,
    pub(super) updated_by: String,
    pub(super) updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct OverrideSql {
    skill_name: String,
    content: String,
    base_hash: String,
    kind: String,
    updated_by: String,
    updated_at: DateTime<Utc>,
}

/// Where an original SKILL.md was found. Code skills win over folder skills, which win over bundled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Code,
    Folder,
    Bundled,
}

impl Origin {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Folder => "folder",
            Self::Bundled => "bundled",
        }
    }
}

/// An original SKILL.md already resolved to its winning source by the caller.
#[derive(Clone, Copy, Debug)]
pub(super) struct Original<'a> {
    pub(super) name: &'a str,
    pub(super) raw: &'a str,
    pub(super) origin: Origin,
}

/// `parseSkillMarkdown`'s result. `frontmatter` holds the defined extra metadata fields, and
/// `error` is set when validation failed.
#[derive(Debug, PartialEq)]
pub(super) struct Doc {
    description: String,
    content: String,
    frontmatter: Option<Map<String, Value>>,
    error: Option<String>,
}

impl Doc {
    fn write_into(self, entry: &mut Map<String, Value>) {
        entry.insert("description".to_owned(), json!(self.description));
        entry.insert("content".to_owned(), json!(self.content));
        if let Some(frontmatter) = self.frontmatter {
            entry.insert("frontmatter".to_owned(), Value::Object(frontmatter));
        }
        if let Some(error) = self.error {
            entry.insert("error".to_owned(), json!(error));
        }
    }
}

/// The project's override rows, ordered by skill name as the storage domain lists them.
pub(super) async fn list_overrides(
    pool: &PgPool,
    org_id: &str,
    project_id: &str,
) -> Result<Vec<OverrideRow>, sqlx::Error> {
    let rows = sqlx::query_as::<_, OverrideSql>(LIST_SQL)
        .bind(org_id)
        .bind(project_id)
        .fetch_all(pool)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| OverrideRow {
            kind: if row.kind == "created" {
                Kind::Created
            } else {
                Kind::Edit
            },
            skill_name: row.skill_name,
            content: row.content,
            base_hash: row.base_hash,
            updated_by: row.updated_by,
            updated_at: row.updated_at,
        })
        .collect())
}

/// `listFactorySkills`: created skills no original shadows, plus every original with its edit
/// applied, sorted by name in UTF-16 code-unit order. Edits of names with no original are dropped.
pub(super) fn catalog(
    originals: &[Original<'_>],
    overrides: &[OverrideRow],
    yaml: YamlDecoder<'_>,
) -> Result<Vec<Value>, UnsupportedFrontmatter> {
    let originals: BTreeMap<&str, &Original<'_>> = originals
        .iter()
        .map(|original| (original.name, original))
        .collect();
    let edits: HashMap<&str, &OverrideRow> = overrides
        .iter()
        .map(|row| (row.skill_name.as_str(), row))
        .collect();

    let created = overrides
        .iter()
        .filter(|row| row.kind == Kind::Created && !originals.contains_key(row.skill_name.as_str()))
        .map(|row| Ok((row.skill_name.as_str(), created_info(row, yaml)?)));
    let edited = originals.iter().map(|(name, original)| {
        let name: &str = name;
        let original: &Original<'_> = original;
        Ok((
            name,
            original_info(name, original, edits.get(name).copied(), yaml)?,
        ))
    });

    let mut skills = created.chain(edited).collect::<Result<Vec<_>, _>>()?;
    skills.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    Ok(skills.into_iter().map(|(_, entry)| entry).collect())
}

/// The response body: `canEdit` is present only on the project-scoped read.
pub(super) fn response(skills: Vec<Value>, can_edit: Option<bool>) -> Value {
    match can_edit {
        Some(can_edit) => json!({ "skills": skills, "canEdit": can_edit }),
        None => json!({ "skills": skills }),
    }
}

/// `createdSkillInfo`.
fn created_info(row: &OverrideRow, yaml: YamlDecoder<'_>) -> Result<Value, UnsupportedFrontmatter> {
    let mut entry = skill_entry(&row.skill_name, &row.content, None, yaml)?;
    entry.insert("created".to_owned(), stamp(&row.updated_by, row.updated_at));
    Ok(Value::Object(entry))
}

/// `originalSkillInfo`: the edit's text replaces the original's when one exists, and
/// `originalChanged` records whether the original moved since the edit was saved.
fn original_info(
    name: &str,
    original: &Original<'_>,
    edit: Option<&OverrideRow>,
    yaml: YamlDecoder<'_>,
) -> Result<Value, UnsupportedFrontmatter> {
    let text = edit.map_or(original.raw, |row| row.content.as_str());
    let mut entry = skill_entry(name, text, Some(original.origin), yaml)?;
    if let Some(row) = edit {
        entry.insert("edited".to_owned(), stamp(&row.updated_by, row.updated_at));
        entry.insert(
            "originalChanged".to_owned(),
            json!(content_hash(original.raw) != row.base_hash),
        );
    }
    Ok(Value::Object(entry))
}

pub(super) fn skill_entry(
    name: &str,
    text: &str,
    origin: Option<Origin>,
    yaml: YamlDecoder<'_>,
) -> Result<Map<String, Value>, UnsupportedFrontmatter> {
    let mut entry = Map::new();
    entry.insert("name".to_owned(), json!(name));
    parse_skill_markdown(name, text, yaml)?.write_into(&mut entry);
    entry.insert(
        "origin".to_owned(),
        json!(origin.map_or("project", Origin::as_str)),
    );
    entry.insert(
        "builtIn".to_owned(),
        json!(origin.is_some() && FACTORY_SKILL_NAMES.contains(&name)),
    );
    Ok(entry)
}

pub(super) fn stamp(actor: &str, updated_at: DateTime<Utc>) -> Value {
    json!({
        "updatedBy": actor,
        "updatedAt": iso_millis(updated_at.timestamp_millis()),
    })
}

/// `hashSkillContent`: lowercase hex SHA-256 of the raw SKILL.md text.
pub(super) fn content_hash(raw: &str) -> String {
    format!("{:x}", Sha256::digest(raw.as_bytes()))
}

pub(super) fn validate_skill_markdown(
    name: &str,
    raw: &str,
    yaml: YamlDecoder<'_>,
) -> Result<Option<String>, UnsupportedFrontmatter> {
    match read_frontmatter(raw, yaml) {
        Err(FrontmatterError::Unsupported) => Err(UnsupportedFrontmatter),
        Err(FrontmatterError::Invalid(message)) => {
            Ok(Some(format!("Invalid frontmatter: {message}")))
        }
        Ok((data, _)) => {
            let errors = validate_metadata(name, &data);
            Ok((!errors.is_empty()).then(|| errors.join("\n")))
        }
    }
}

/// `parseSkillMarkdown` through `validateSkillContent`, for the file named `name`.
fn parse_skill_markdown(
    name: &str,
    raw: &str,
    yaml: YamlDecoder<'_>,
) -> Result<Doc, UnsupportedFrontmatter> {
    Ok(match read_frontmatter(raw, yaml) {
        Err(FrontmatterError::Unsupported) => return Err(UnsupportedFrontmatter),
        Err(FrontmatterError::Invalid(message)) => Doc {
            description: String::new(),
            content: strip_frontmatter(raw),
            frontmatter: None,
            error: Some(format!("Invalid frontmatter: {message}")),
        },
        Ok((data, body)) => {
            let errors = validate_metadata(name, &data);
            let description = match data.get("description") {
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            let mut extra = Map::new();
            for key in EXTRA_KEYS {
                if let Some(value) = data.get(key) {
                    extra.insert(key.to_owned(), value.clone());
                }
            }
            Doc {
                description,
                content: js_trim(body).to_owned(),
                frontmatter: (!extra.is_empty()).then_some(extra),
                error: (!errors.is_empty()).then(|| errors.join("\n")),
            }
        }
    })
}

/// The frontmatter mapping and the trimmed body of a SKILL.md, or `None` when its frontmatter
/// cannot be decoded. Matches `extractSkillFrontmatter`: `instructions` is the body after the fence.
pub(super) fn skill_document(raw: &str, yaml: YamlDecoder<'_>) -> Option<(Map<String, Value>, String)> {
    let (data, body) = read_frontmatter(raw, yaml).ok()?;
    Some((data, js_trim(body).to_owned()))
}

/// `parseFrontmatter`: the decoded mapping and the body after the closing fence. `Err` is
/// frontmatter that cannot be decoded. Text without an opening fence has an empty mapping.
fn read_frontmatter<'a>(
    raw: &'a str,
    yaml: YamlDecoder<'_>,
) -> Result<(Map<String, Value>, &'a str), FrontmatterError> {
    let text = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let Some(after_open) = text.strip_prefix("---") else {
        return Ok((Map::new(), text));
    };
    if after_open.starts_with('-') {
        return Ok((Map::new(), text));
    }

    let first_line_end = after_open.find('\n');
    let first_line = first_line_end.map_or(after_open, |end| &after_open[..end]);
    let language = js_trim(first_line).to_lowercase();
    let mut rest = after_open;
    if !language.is_empty() {
        rest = first_line_end.map_or("", |end| &after_open[end..]);
    }

    let mut close = None;
    let mut from = 0;
    while let Some(index) = rest[from..].find("\n---").map(|found| found + from) {
        let mut end = index + 4;
        while rest
            .as_bytes()
            .get(end)
            .is_some_and(|b| *b == b' ' || *b == b'\t')
        {
            end += 1;
        }
        if matches!(rest[end..].chars().next(), None | Some('\n' | '\r')) {
            close = Some((index, end));
            break;
        }
        from = index + 1;
    }

    let (block_raw, content) = match close {
        Some((index, end)) => {
            let after_close = rest[end..].strip_prefix('\r').unwrap_or(&rest[end..]);
            let after_close = after_close.strip_prefix('\n').unwrap_or(after_close);
            (&rest[..index], after_close)
        }
        None => (rest, ""),
    };
    let cleaned = strip_cr_before_lf(block_raw);
    let block = cleaned.as_str();
    Ok((parse_block(block, &language, yaml)?, content))
}

/// `parseBlock`: comment-only blocks are empty, and the language tag picks the decoder.
fn parse_block(
    block: &str,
    language: &str,
    yaml: YamlDecoder<'_>,
) -> Result<Map<String, Value>, FrontmatterError> {
    if block
        .split('\n')
        .all(|line| js_trim(line).is_empty() || js_trim(line).starts_with('#'))
    {
        return Ok(Map::new());
    }
    let value = match language {
        "" | "yaml" | "yml" => yaml(block).ok_or(FrontmatterError::Unsupported)?,
        "json" => {
            serde_json::from_str::<Value>(block).map_err(|_| FrontmatterError::Unsupported)?
        }
        "js" | "javascript" => {
            return Err(FrontmatterError::Invalid(
                "JavaScript frontmatter is not supported".to_owned(),
            ));
        }
        other => {
            return Err(FrontmatterError::Invalid(format!(
                "Frontmatter language \"{other}\" is not supported"
            )));
        }
    };
    match value {
        Value::Null => Ok(Map::new()),
        Value::Object(map) => Ok(map),
        _ => Err(FrontmatterError::Invalid(
            "Frontmatter must be a mapping of fields".to_owned(),
        )),
    }
}

/// `stripFrontmatter`: drop `^---\r?\n[\s\S]*?\r?\n---\r?\n?` and trim the rest.
fn strip_frontmatter(raw: &str) -> String {
    let body = frontmatter_end(raw).map_or(raw, |end| &raw[end..]);
    js_trim(body).to_owned()
}

fn frontmatter_end(raw: &str) -> Option<usize> {
    if !raw.starts_with("---") {
        return None;
    }
    let mut open = 3;
    if raw[open..].starts_with('\r') {
        open += 1;
    }
    if !raw[open..].starts_with('\n') {
        return None;
    }
    let body_start = open + 1;
    let body = &raw[body_start..];
    let (close_at, separator) = body.char_indices().find_map(|(offset, _)| {
        let tail = &body[offset..];
        if tail.starts_with("\r\n---") {
            Some((body_start + offset, 5))
        } else if tail.starts_with("\n---") {
            Some((body_start + offset, 4))
        } else {
            None
        }
    })?;
    let mut end = close_at + separator;
    if raw[end..].starts_with('\r') {
        end += 1;
    }
    if raw[end..].starts_with('\n') {
        end += 1;
    }
    Some(end)
}

/// `validateSkillMetadata` errors, in the shipped order, for `name`.
fn validate_metadata(name: &str, data: &Map<String, Value>) -> Vec<String> {
    let mut errors = Vec::new();
    name_errors(data.get("name"), &mut errors);
    description_errors(data.get("description"), &mut errors);
    match data.get("license") {
        None | Some(Value::Null | Value::String(_)) => {}
        other => errors.push(format!(
            "license: Expected string, received {}",
            js_typeof(other)
        )),
    }
    match data.get("user-invocable") {
        None | Some(Value::Bool(_)) => {}
        other => errors.push(format!(
            "user-invocable: Expected boolean, received {}",
            js_typeof(other)
        )),
    }
    match data.get("metadata") {
        None | Some(Value::Null | Value::Object(_)) => {}
        Some(Value::Array(_)) => {
            errors.push("metadata: Expected object, received array".to_owned())
        }
        other => errors.push(format!(
            "metadata: Expected object, received {}",
            js_typeof(other)
        )),
    }
    if let Some(Value::String(declared)) = data.get("name")
        && declared != name
    {
        errors.push(format!(
            "Skill name \"{declared}\" must match directory name \"{name}\""
        ));
    }
    errors
}

fn name_errors(value: Option<&Value>, errors: &mut Vec<String>) {
    let Some(Value::String(name)) = value else {
        errors.push(format!(
            "name: Expected string, received {}",
            js_typeof(value)
        ));
        return;
    };
    if name.is_empty() {
        errors.push("name: Skill name cannot be empty".to_owned());
        return;
    }
    if utf16_len(name) > NAME_MAX {
        errors.push(format!(
            "name: Skill name must be {NAME_MAX} characters or less"
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        errors.push(
            "name: Skill name must contain only lowercase letters, numbers, and hyphens".to_owned(),
        );
    }
    if name.starts_with('-') || name.ends_with('-') {
        errors.push("name: Skill name must not start or end with a hyphen".to_owned());
    }
    if name.contains("--") {
        errors.push("name: Skill name must not contain consecutive hyphens".to_owned());
    }
}

fn description_errors(value: Option<&Value>, errors: &mut Vec<String>) {
    let Some(Value::String(description)) = value else {
        errors.push(format!(
            "description: Expected string, received {}",
            js_typeof(value)
        ));
        return;
    };
    if description.is_empty() {
        errors.push("description: Skill description cannot be empty".to_owned());
        return;
    }
    if utf16_len(description) > DESCRIPTION_MAX {
        errors.push(format!(
            "description: Skill description must be {DESCRIPTION_MAX} characters or less"
        ));
    }
    if js_trim(description).is_empty() {
        errors.push("description: Skill description cannot be only whitespace".to_owned());
    }
}

/// `typeof` of a JSON-decoded value. Arrays and `null` are `object`, and a missing key is `undefined`.
fn js_typeof(value: Option<&Value>) -> &'static str {
    match value {
        None => "undefined",
        Some(Value::String(_)) => "string",
        Some(Value::Number(_)) => "number",
        Some(Value::Bool(_)) => "boolean",
        Some(_) => "object",
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// JavaScript `String.prototype.trim`: WhiteSpace and LineTerminator, including U+FEFF but not U+0085.
pub(super) fn js_trim(raw: &str) -> &str {
    raw.trim_matches(|c: char| c == '\u{FEFF}' || (c.is_whitespace() && c != '\u{85}'))
}

/// `block.replace(/\r(?=\n|$)/g, "")`.
fn strip_cr_before_lf(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' && chars.peek().is_none_or(|next| *next == '\n') {
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The JSON-language path needs no YAML decoder; any YAML use fails the test.
    fn no_yaml(_: &str) -> Option<Value> {
        None
    }

    fn row(
        name: &str,
        content: &str,
        kind: Kind,
        base_hash: &str,
    ) -> Result<OverrideRow, Box<dyn std::error::Error>> {
        Ok(OverrideRow {
            skill_name: name.to_owned(),
            content: content.to_owned(),
            base_hash: base_hash.to_owned(),
            kind,
            updated_by: "parity-user".to_owned(),
            updated_at: DateTime::parse_from_rfc3339("2026-01-05T01:02:03.004567Z")?
                .with_timezone(&Utc),
        })
    }

    #[test]
    fn edit_shows_edited_text_and_original_change_flag() -> TestResult {
        let original = "---json\n{\"name\":\"factory-plan\",\"description\":\"Plan it\"}\n---\nOriginal body\n";
        let originals = [Original {
            name: "factory-plan",
            raw: original,
            origin: Origin::Bundled,
        }];
        let edits = [row(
            "factory-plan",
            "---json\n{\"name\":\"factory-plan\",\"description\":\"Plan edit\"}\n---\nEdited body\n",
            Kind::Edit,
            "stale",
        )?];
        let skills = catalog(&originals, &edits, &no_yaml)?;
        let plan = &skills[0];
        assert_eq!(plan["description"], "Plan edit");
        assert_eq!(plan["content"], "Edited body");
        assert_eq!(plan["origin"], "bundled");
        assert_eq!(plan["builtIn"], true);
        assert_eq!(plan["originalChanged"], true);
        assert_eq!(plan["edited"]["updatedAt"], "2026-01-05T01:02:03.004Z");
        Ok(())
    }

    #[test]
    fn created_skill_is_listed_with_project_origin_and_sorted_by_name() -> TestResult {
        let originals = [Original {
            name: "factory-triage",
            raw: "---json\n{\"name\":\"factory-triage\",\"description\":\"T\"}\n---\nx",
            origin: Origin::Bundled,
        }];
        let overrides = [row(
            "zeta-skill",
            "---json\n{\"name\":\"zeta-skill\",\"description\":\"Z\"}\n---\nZ body",
            Kind::Created,
            "",
        )?];
        let skills = catalog(&originals, &overrides, &no_yaml)?;
        let names: Vec<&str> = skills.iter().filter_map(|s| s["name"].as_str()).collect();
        assert_eq!(names, ["factory-triage", "zeta-skill"]);
        assert_eq!(skills[1]["origin"], "project");
        assert_eq!(skills[1]["builtIn"], false);
        assert_eq!(skills[1]["created"]["updatedBy"], "parity-user");
        Ok(())
    }

    #[test]
    fn edit_of_missing_original_is_not_listed() -> TestResult {
        let overrides = [row(
            "gone-skill",
            "---json\n{\"name\":\"gone-skill\",\"description\":\"G\"}\n---\nG",
            Kind::Edit,
            "",
        )?];
        assert!(catalog(&[], &overrides, &no_yaml)?.is_empty());
        Ok(())
    }

    #[test]
    fn name_mismatch_is_reported_as_error() -> TestResult {
        let doc = parse_skill_markdown(
            "factory-plan",
            "---json\n{\"name\":\"plan\",\"description\":\"P\",\"license\":null}\n---\nBody",
            &no_yaml,
        )?;
        assert_eq!(
            doc.error.as_deref(),
            Some("Skill name \"plan\" must match directory name \"factory-plan\"")
        );
        assert_eq!(doc.description, "P");
        assert_eq!(doc.content, "Body");
        assert_eq!(
            doc.frontmatter.as_ref().and_then(|m| m.get("license")),
            Some(&Value::Null)
        );
        Ok(())
    }

    #[test]
    fn missing_frontmatter_reports_name_and_description_errors() -> TestResult {
        let doc = parse_skill_markdown("plain", "  Just text  ", &no_yaml)?;
        assert_eq!(
            doc.error.as_deref(),
            Some(
                "name: Expected string, received undefined\ndescription: Expected string, received undefined"
            )
        );
        assert_eq!(doc.content, "Just text");
        assert_eq!(doc.frontmatter, None);
        Ok(())
    }

    #[test]
    fn unsupported_language_is_an_invalid_frontmatter_error() -> TestResult {
        let doc = parse_skill_markdown(
            "toml-skill",
            "---toml\nname = 'x'\n---\nBody text",
            &no_yaml,
        )?;
        assert_eq!(
            doc.error.as_deref(),
            Some("Invalid frontmatter: Frontmatter language \"toml\" is not supported")
        );
        assert_eq!(doc.description, "");
        assert_eq!(doc.content, "---toml\nname = 'x'\n---\nBody text");
        Ok(())
    }
}
