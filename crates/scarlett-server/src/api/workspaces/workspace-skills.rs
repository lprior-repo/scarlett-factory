use axum::http::{StatusCode, request::Parts};
use axum::response::Response;
use scarlett_runtime::session_runtime::workspace_fs::{
    Checkout, EntryKind, FsError, WorkspacePath,
};
use serde_json::{Value, json};
use std::collections::HashSet;

use super::filesystem::failure;
use super::registrations;
use super::{
    ProjectReads, Request, RequestAuth, error_parts, invalid_query_parts, missing_query_issue,
    native_json, ok_parts,
};

#[path = "workspace-skill-install.rs"]
pub(super) mod install;

const SKILLS_ROOT: &str = ".agents/skills";
const MAX_SKILLS: usize = 128;
const MAX_SKILL_FILES: usize = 256;
const MAX_CATALOG_BYTES: usize = 4 * 1024 * 1024;
const MAX_SEARCH_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOP_K: usize = 100;

struct Skill {
    name: String,
    description: String,
    path: String,
    instructions: String,
    license: Option<Value>,
    compatibility: Option<Value>,
    user_invocable: Option<Value>,
    metadata: Option<Value>,
    references: Vec<String>,
    scripts: Vec<String>,
    assets: Vec<String>,
}

struct Catalog {
    configured: bool,
    skills: Vec<Skill>,
}

struct AmbiguousSkill;

enum SkillLookup<T> {
    Ambiguous,
    Unconfigured,
    MissingSkill,
    MissingContent,
    Found(T),
}

pub(super) async fn handle(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    rest: &str,
    request: Request,
) -> Response {
    match (request.method().as_str(), rest) {
        ("GET", "skills") => list(storage, auth, id, request).await,
        ("GET", "skills/search") => search(storage, auth, id, request).await,
        ("GET", path) if path.starts_with("skills/") => {
            detail_route(storage, auth, id, path, request).await
        }
        _ => error_parts_from_request(StatusCode::NOT_FOUND, "Not found", &request),
    }
}

async fn list(storage: &ProjectReads, auth: &RequestAuth, id: &str, request: Request) -> Response {
    let (parts, _) = request.into_parts();
    let outcome = registrations::read(storage, auth, id, catalog).await;
    match outcome {
        Ok(Some(Ok(catalog))) => ok_parts(
            json!({
                "skills": catalog.skills.iter().map(skill_metadata).collect::<Vec<_>>(),
                "isSkillsConfigured": catalog.configured,
            }),
            &parts,
        ),
        Ok(Some(Err(cause))) => failure(cause, SKILLS_ROOT, &parts.headers),
        Ok(None) => ok_parts(json!({"skills": [], "isSkillsConfigured": false}), &parts),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn detail_route(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    route: &str,
    request: Request,
) -> Response {
    let Some(route) = route.strip_prefix("skills/") else {
        return error_parts_from_request(StatusCode::NOT_FOUND, "Not found", &request);
    };
    let Some((raw_name, subroute)) = route.split_once('/') else {
        return skill_detail(storage, auth, id, route, false, request).await;
    };
    if subroute == "references" {
        return skill_detail(storage, auth, id, raw_name, true, request).await;
    }
    if let Some(reference_path) = subroute.strip_prefix("references/") {
        return reference_read(storage, auth, id, raw_name, reference_path, request).await;
    }
    error_parts_from_request(StatusCode::NOT_FOUND, "Not found", &request)
}

async fn skill_detail(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    raw_name: &str,
    references_only: bool,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    if parts.uri.query().is_some_and(|query| query.len() > 8192) {
        return error_parts(
            &parts,
            StatusCode::URI_TOO_LONG,
            "Workspace query is too large",
        );
    }
    let Some(name) = decode_segment(raw_name) else {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid skill name");
    };
    let identifier = query_value(&parts, "path").unwrap_or(name);
    if !safe_relative_path(&identifier) {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid skill path");
    }
    let lookup = identifier.clone();
    let outcome = registrations::read(storage, auth, id, move |checkout| {
        let catalog = catalog(checkout)?;
        Ok(if !catalog.configured {
            SkillLookup::Unconfigured
        } else {
            match find_skill(catalog, &lookup) {
                Ok(Some(skill)) => SkillLookup::Found(skill),
                Ok(None) => SkillLookup::MissingSkill,
                Err(AmbiguousSkill) => SkillLookup::Ambiguous,
            }
        })
    })
    .await;
    match outcome {
        Ok(Some(Ok(SkillLookup::Ambiguous))) => error_parts(
            &parts,
            StatusCode::INTERNAL_SERVER_ERROR,
            "Multiple local skills share this name; specify the skill path",
        ),
        Ok(Some(Ok(SkillLookup::Found(skill)))) if references_only => ok_parts(
            json!({"skillName":skill.name,"references":skill.references}),
            &parts,
        ),
        Ok(Some(Ok(SkillLookup::Found(skill)))) => ok_parts(skill_detail_value(&skill), &parts),
        Ok(Some(Ok(SkillLookup::Unconfigured))) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            "No workspace with skills configured",
        ),
        Ok(None) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            "No workspace with skills configured",
        ),
        Ok(Some(Ok(SkillLookup::MissingSkill | SkillLookup::MissingContent))) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            format!("Skill \"{identifier}\" not found"),
        ),
        Ok(Some(Err(cause))) => failure(cause, SKILLS_ROOT, &parts.headers),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn reference_read(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    raw_name: &str,
    raw_reference: &str,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    if parts.uri.query().is_some_and(|query| query.len() > 8192) {
        return error_parts(
            &parts,
            StatusCode::URI_TOO_LONG,
            "Workspace query is too large",
        );
    }
    let Some(name) = decode_segment(raw_name) else {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid skill name");
    };
    let Some(reference) = decode_segment(raw_reference) else {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid reference path");
    };
    if !safe_relative_path(&reference) {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid reference path");
    }
    let identifier = match query_value(&parts, "path") {
        Some(path) => path,
        None => name.clone(),
    };
    if !safe_relative_path(&identifier) {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Invalid skill path");
    }
    let requested_reference = reference.clone();
    let lookup = identifier.clone();
    let outcome = registrations::read(storage, auth, id, move |checkout| {
        let catalog = catalog(checkout)?;
        if !catalog.configured {
            return Ok(SkillLookup::Unconfigured);
        }
        let skill = match find_skill(catalog, &lookup) {
            Ok(Some(skill)) => skill,
            Ok(None) => return Ok(SkillLookup::MissingSkill),
            Err(AmbiguousSkill) => return Ok(SkillLookup::Ambiguous),
        };
        let skill_name = skill.name;
        let path = WorkspacePath::parse(&format!(
            "{}/references/{}",
            skill.path, requested_reference
        ))?;
        match checkout.read(&path) {
            Ok(content) => Ok(SkillLookup::Found((
                skill_name,
                String::from_utf8_lossy(&content).into_owned(),
            ))),
            Err(FsError::System(rustix::io::Errno::NOENT)) => Ok(SkillLookup::MissingContent),
            Err(cause) => Err(cause),
        }
    })
    .await;
    match outcome {
        Ok(Some(Ok(SkillLookup::Ambiguous))) => error_parts(
            &parts,
            StatusCode::INTERNAL_SERVER_ERROR,
            "Multiple local skills share this name; specify the skill path",
        ),
        Ok(Some(Ok(SkillLookup::Found((skill_name, content))))) => ok_parts(
            json!({"skillName":skill_name,"referencePath":reference,"content":content}),
            &parts,
        ),
        Ok(Some(Ok(SkillLookup::MissingContent))) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            format!("Reference \"{reference}\" not found in skill \"{name}\""),
        ),
        Ok(Some(Ok(SkillLookup::MissingSkill))) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            format!("Skill \"{identifier}\" not found"),
        ),
        Ok(Some(Ok(SkillLookup::Unconfigured))) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            "No workspace with skills configured",
        ),
        Ok(Some(Err(cause))) => failure(cause, &reference, &parts.headers),
        Ok(None) => error_parts(
            &parts,
            StatusCode::NOT_FOUND,
            "No workspace with skills configured",
        ),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

async fn search(
    storage: &ProjectReads,
    auth: &RequestAuth,
    id: &str,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    if parts.uri.query().is_some_and(|query| query.len() > 8192) {
        return error_parts(
            &parts,
            StatusCode::URI_TOO_LONG,
            "Workspace query is too large",
        );
    }
    let values = crate::units::factory_hono_query::project(
        parts.uri.query(),
        &[
            "query",
            "topK",
            "minScore",
            "skillNames",
            "includeReferences",
        ],
    );
    let mut issues = Vec::new();
    let query = match values.get("query").map(Vec::as_slice) {
        Some([value]) => value.clone(),
        Some(_) => {
            issues.push(
                json!({"field":"query","message":"Invalid input: expected string, received array"}),
            );
            String::new()
        }
        None => {
            issues.push(missing_query_issue("query"));
            String::new()
        }
    };
    let top_k = parse_number(&values, "topK", 5.0, &mut issues);
    let min_score = parse_number(&values, "minScore", 0.0, &mut issues);
    let include_references = match values.get("includeReferences").map(Vec::as_slice) {
        None => true,
        Some([value]) => match value.as_str() {
            "true" => true,
            "false" => false,
            _ => {
                issues.push(json!({"field":"includeReferences","message":"Invalid input: expected boolean, received string"}));
                true
            }
        },
        Some(_) => {
            issues.push(json!({"field":"includeReferences","message":"Invalid input: expected boolean, received array"}));
            true
        }
    };
    let skill_names = match values.get("skillNames").map(Vec::as_slice) {
        None => None,
        Some([value]) => Some(
            value
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect::<HashSet<_>>(),
        ),
        Some(_) => {
            issues.push(json!({"field":"skillNames","message":"Invalid input: expected string, received array"}));
            None
        }
    };
    if !issues.is_empty() {
        return invalid_query_parts(&parts, issues);
    }
    if query.is_empty() {
        return error_parts(&parts, StatusCode::BAD_REQUEST, "Search query is required");
    }
    let request_query = query.clone();
    let outcome = registrations::read(storage, auth, id, move |checkout| {
        let catalog = match catalog(checkout) {
            Ok(catalog) => catalog,
            Err(FsError::Limit) => return Ok(Err(())),
            Err(cause) => return Err(cause),
        };
        if !catalog.configured {
            return Ok(Ok(Vec::new()));
        }
        match search_catalog(
            checkout,
            catalog,
            &request_query,
            top_k,
            min_score,
            skill_names,
            include_references,
        ) {
            Ok(results) => Ok(Ok(results)),
            Err(FsError::Limit) => Ok(Err(())),
            Err(cause) => Err(cause),
        }
    })
    .await;
    match outcome {
        Ok(Some(Ok(Ok(results)))) => ok_parts(json!({"results":results,"query":query}), &parts),
        Ok(Some(Ok(Err(())))) => error_parts(
            &parts,
            StatusCode::SERVICE_UNAVAILABLE,
            "Workspace skill search resource limit exceeded",
        ),
        Ok(Some(Err(cause))) => failure(cause, SKILLS_ROOT, &parts.headers),
        Ok(None) => ok_parts(json!({"results":[],"query":query}), &parts),
        Err(cause) => registrations::unavailable(&parts.headers, cause),
    }
}

fn parse_number(
    values: &indexmap::IndexMap<&str, Vec<String>>,
    name: &str,
    default: f64,
    issues: &mut Vec<Value>,
) -> f64 {
    match values.get(name).map(Vec::as_slice) {
        None => default,
        Some([value]) => {
            match value.parse::<f64>() {
                Ok(number) if number.is_finite() => number,
                _ => {
                    issues.push(json!({"field":name,"message":"Invalid input: expected number, received NaN"}));
                    default
                }
            }
        }
        Some(_) => {
            issues.push(
                json!({"field":name,"message":"Invalid input: expected number, received NaN"}),
            );
            default
        }
    }
}

fn skill_root(checkout: &Checkout) -> Result<Option<WorkspacePath>, FsError> {
    let root = WorkspacePath::parse(SKILLS_ROOT)?;
    match checkout.stat(&root) {
        Ok(stat) if stat.kind == EntryKind::Directory => Ok(Some(root)),
        Ok(_) => Err(FsError::Unsafe),
        Err(FsError::System(rustix::io::Errno::NOENT)) => Ok(None),
        Err(cause) => Err(cause),
    }
}

pub(super) fn configured(checkout: &Checkout) -> bool {
    matches!(skill_root(checkout), Ok(Some(_)))
}

fn catalog(checkout: &Checkout) -> Result<Catalog, FsError> {
    let Some(root) = skill_root(checkout)? else {
        return Ok(Catalog {
            configured: false,
            skills: Vec::new(),
        });
    };
    let entries = checkout.list(&root, false)?;
    if entries.len() > MAX_SKILLS {
        return Err(FsError::Limit);
    }
    let mut skills = Vec::new();
    let mut catalog_bytes = 0usize;
    let mut file_count = 0usize;
    for entry in entries
        .into_iter()
        .filter(|entry| entry.kind == EntryKind::Directory)
    {
        let skill_path = format!("{SKILLS_ROOT}/{}", entry.name);
        let file = WorkspacePath::parse(&format!("{skill_path}/SKILL.md"))?;
        let content = match checkout.stat(&file) {
            Ok(stat) if stat.kind == EntryKind::Directory => continue,
            Ok(_) => match checkout.read(&file) {
                Ok(content) => content,
                Err(FsError::System(rustix::io::Errno::NOENT)) => continue,
                Err(cause) => return Err(cause),
            },
            Err(FsError::System(rustix::io::Errno::NOENT)) => continue,
            Err(cause) => return Err(cause),
        };
        catalog_bytes = catalog_bytes
            .checked_add(content.len())
            .ok_or(FsError::Limit)?;
        if catalog_bytes > MAX_CATALOG_BYTES {
            return Err(FsError::Limit);
        }
        let raw = String::from_utf8_lossy(&content);
        let skill = parse_skill(checkout, &raw, &entry.name, &skill_path)?;
        file_count = file_count
            .checked_add(skill.references.len() + skill.scripts.len() + skill.assets.len())
            .ok_or(FsError::Limit)?;
        if file_count > MAX_SKILL_FILES {
            return Err(FsError::Limit);
        }
        skills.push(skill);
    }
    skills.sort_unstable_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.path.cmp(&right.path))
    });
    Ok(Catalog {
        configured: true,
        skills,
    })
}

fn parse_skill(
    checkout: &Checkout,
    raw: &str,
    directory: &str,
    path: &str,
) -> Result<Skill, FsError> {
    let (frontmatter, instructions) = split_frontmatter(raw);
    let metadata = frontmatter
        .and_then(crate::units::skill_yaml::decode)
        .unwrap_or_else(|| json!({}));
    let mut fields = metadata.as_object().cloned().unwrap_or_default();
    let name = fields
        .remove("name")
        .and_then(|value| value.as_str().map(str::to_owned))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| directory.to_owned());
    let description = fields
        .remove("description")
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let license = fields.remove("license");
    let compatibility = fields.remove("compatibility");
    let user_invocable = fields.remove("user-invocable");
    let metadata = fields.remove("metadata");
    Ok(Skill {
        name,
        description,
        path: path.to_owned(),
        instructions: instructions.trim().to_owned(),
        license,
        compatibility,
        user_invocable,
        metadata,
        references: discover_files(checkout, path, "references")?,
        scripts: discover_files(checkout, path, "scripts")?,
        assets: discover_files(checkout, path, "assets")?,
    })
}

fn split_frontmatter(raw: &str) -> (Option<&str>, &str) {
    let normalized = raw
        .strip_prefix("---\r\n")
        .or_else(|| raw.strip_prefix("---\n"));
    let Some(rest) = normalized else {
        return (None, raw);
    };
    let offset = raw.len() - rest.len();
    for (index, line) in rest.split_inclusive('\n').enumerate() {
        let value = line.trim_end_matches(['\r', '\n']);
        if value == "---" {
            let start = offset;
            let end = start
                + rest
                    .split_inclusive('\n')
                    .take(index)
                    .map(str::len)
                    .sum::<usize>();
            let body = &raw[end + line.len()..];
            return (Some(&raw[start..end]), body);
        }
    }
    (None, raw)
}

fn discover_files(
    checkout: &Checkout,
    skill_path: &str,
    subdirectory: &str,
) -> Result<Vec<String>, FsError> {
    let path = WorkspacePath::parse(&format!("{skill_path}/{subdirectory}"))?;
    match checkout.list(&path, true) {
        Ok(entries) => {
            let mut files = entries
                .into_iter()
                .filter(|entry| entry.kind == EntryKind::File)
                .map(|entry| entry.name)
                .collect::<Vec<_>>();
            files.sort_unstable();
            if files.len() > MAX_SKILL_FILES {
                return Err(FsError::Limit);
            }
            Ok(files)
        }
        Err(FsError::System(rustix::io::Errno::NOENT)) => Ok(Vec::new()),
        Err(cause) => Err(cause),
    }
}

fn skill_metadata(skill: &Skill) -> Value {
    let mut value = json!({"name":skill.name,"description":skill.description,"path":skill.path});
    for (field, item) in [
        ("license", &skill.license),
        ("compatibility", &skill.compatibility),
    ] {
        if let Some(item) = item {
            value[field] = item.clone();
        }
    }
    if let Some(item) = &skill.metadata {
        value["metadata"] = item.clone();
    }
    if let Some(item) = &skill.user_invocable {
        value["user-invocable"] = item.clone();
    }
    value
}

fn skill_detail_value(skill: &Skill) -> Value {
    let mut value = skill_metadata(skill);
    value["instructions"] = json!(skill.instructions);
    value["source"] = json!({"type":"local","projectPath":skill.path});
    value["references"] = json!(skill.references);
    value["scripts"] = json!(skill.scripts);
    value["assets"] = json!(skill.assets);
    value
}

pub(in crate::units) fn activation(
    checkout: &Checkout,
    name: &str,
) -> Result<crate::units::agent_skills::Activation, FsError> {
    use crate::units::agent_skills::Activation;
    use std::fmt::Write;

    let skill = match find_skill(catalog(checkout)?, name) {
        Ok(Some(skill)) => skill,
        Ok(None) => return Ok(Activation::Absent),
        Err(AmbiguousSkill) => return Ok(Activation::Hidden),
    };
    if skill.user_invocable == Some(Value::Bool(false)) {
        return Ok(Activation::Hidden);
    }
    let mut contents = skill.instructions;
    for (heading, directory, files) in [
        ("References", "references", skill.references),
        ("Scripts", "scripts", skill.scripts),
        ("Assets", "assets", skill.assets),
    ] {
        if !files.is_empty() {
            let _ = write!(contents, "\n\n## {heading}");
            for file in files {
                let _ = write!(contents, "\n- {directory}/{file}");
            }
        }
    }
    Ok(Activation::Ready(contents))
}

pub(in crate::units) fn assigned_detail(
    checkout: &Checkout,
    identifier: &str,
    assignments: Option<&Value>,
) -> Result<Option<Value>, FsError> {
    let Some(skill) = find_skill(catalog(checkout)?, identifier).map_err(|AmbiguousSkill| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "Ambiguous skill name")
    })?
    else {
        return Ok(None);
    };
    let skill_file = format!("{}/SKILL.md", skill.path);
    let has_assignment_list =
        assignments.is_some_and(|value| value.is_object() || value.is_array());
    let config = assignments
        .and_then(|assignments| {
            assignments.as_object().and_then(|assignments| {
                [
                    identifier,
                    skill.name.as_str(),
                    skill.path.as_str(),
                    skill_file.as_str(),
                ]
                .into_iter()
                .find_map(|key| assignments.get(key))
            })
        })
        .or_else(|| {
            assignments.and_then(Value::as_array).and_then(|variants| {
                variants.iter().find_map(|variant| {
                    variant
                        .get("value")
                        .and_then(Value::as_object)
                        .and_then(|assignments| {
                            [
                                identifier,
                                skill.name.as_str(),
                                skill.path.as_str(),
                                skill_file.as_str(),
                            ]
                            .into_iter()
                            .find_map(|key| assignments.get(key))
                        })
                })
            })
        });
    if has_assignment_list && config.is_none() {
        return Ok(None);
    }
    let mut detail = skill_detail_value(&skill);
    if let Some(config) = config {
        for field in ["description", "instructions"] {
            if let Some(value) = config.get(field).and_then(Value::as_str) {
                detail[field] = json!(value);
            }
        }
    }
    Ok(Some(detail))
}

fn find_skill(mut catalog: Catalog, identifier: &str) -> Result<Option<Skill>, AmbiguousSkill> {
    let mut named = catalog
        .skills
        .iter()
        .enumerate()
        .filter(|(_, skill)| skill.name == identifier);
    if let Some((index, _)) = named.next() {
        if named.next().is_some() {
            return Err(AmbiguousSkill);
        }
        return Ok(Some(catalog.skills.swap_remove(index)));
    }
    let path = identifier.strip_suffix("/SKILL.md").unwrap_or(identifier);
    Ok(catalog.skills.into_iter().find(|skill| skill.path == path))
}

fn search_catalog(
    checkout: &Checkout,
    catalog: Catalog,
    query: &str,
    top_k: f64,
    min_score: f64,
    skill_names: Option<HashSet<String>>,
    include_references: bool,
) -> Result<Vec<Value>, FsError> {
    if top_k < 1.0 {
        return Ok(Vec::new());
    }
    let mut documents = Vec::new();
    let mut remaining = MAX_SEARCH_BYTES;
    let mut by_path = std::collections::HashMap::new();
    let mut indexed_files = 0;
    for skill in catalog.skills {
        if skill_names
            .as_ref()
            .is_some_and(|names| !names.contains(&skill.name))
        {
            continue;
        }
        let searchable_metadata = format!("{} {}", skill.name, skill.description);
        indexed_files += 1;
        if indexed_files > MAX_SKILL_FILES {
            return Err(FsError::Limit);
        }
        remaining = remaining
            .checked_sub(skill.instructions.len())
            .and_then(|remaining| remaining.checked_sub(searchable_metadata.len()))
            .ok_or(FsError::Limit)?;
        documents.push((
            format!("{}/SKILL.md", skill.path),
            skill.instructions,
            searchable_metadata,
        ));
        if include_references {
            for reference in skill.references {
                let id = format!("{}/references/{reference}", skill.path);
                indexed_files += 1;
                if indexed_files > MAX_SKILL_FILES {
                    return Err(FsError::Limit);
                }
                let path = WorkspacePath::parse(&id)?;
                let size =
                    usize::try_from(checkout.stat(&path)?.size).map_err(|_| FsError::Limit)?;
                if size > remaining {
                    return Err(FsError::Limit);
                }
                let content = checkout.read_bounded(&path, remaining)?;
                remaining = remaining.checked_sub(content.len()).ok_or(FsError::Limit)?;
                let Ok(content) = String::from_utf8(content) else {
                    continue;
                };
                documents.push((id, content, String::new()));
            }
        }
        by_path.insert(skill.path, skill.name);
    }
    let hits = Checkout::rank_documents_with_fields(
        documents,
        query,
        top_k.min(MAX_TOP_K as f64) as usize,
        min_score,
    )?;
    hits.into_iter().map(|hit| {
        let (directory, source) = hit.id.strip_prefix(".agents/skills/").and_then(|id| id.split_once('/')).ok_or(FsError::Unsafe)?;
        let path = format!("{SKILLS_ROOT}/{directory}");
        let name = by_path.get(&path).ok_or(FsError::Unsafe)?;
        let mut result = json!({"skillName":name,"skillPath":path,"source":source,"content":hit.content,"score":hit.score,"scoreDetails":{"bm25":hit.score}});
        if let Some((start, end)) = hit.line_range {
            result["lineRange"] = json!({"start":start,"end":end});
        }
        Ok(result)
    }).collect()
}

fn query_value(parts: &Parts, name: &str) -> Option<String> {
    url::form_urlencoded::parse(parts.uri.query().unwrap_or_default().as_bytes())
        .find_map(|(key, value)| (key == name).then(|| value.into_owned()))
}

fn decode_segment(value: &str) -> Option<String> {
    crate::spa::percent_decode(value).map(|value| value.into_owned())
}

fn safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && !path.as_bytes().get(1).is_some_and(|byte| *byte == b':')
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

fn error_parts_from_request(status: StatusCode, message: &str, request: &Request) -> Response {
    native_json(status, json!({"error":message}), request.headers())
}
