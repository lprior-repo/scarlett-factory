use super::publish::{add_skill_file_node, parse_skill_frontmatter};
use super::*;
use crate::units::factory_scarlett_api_workspaces::{
    skill_bundle, skills_base, skills_registry_github, upstream_message, upstream_status,
};

pub(in crate::units) async fn import_skills_sh(
    pool: &PgPool,
    request: Request,
    input: Value,
) -> Response {
    let headers = request.headers();
    let scope = match StoredScope::require(request.extensions(), headers) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let (Some(owner), Some(repo), Some(skill)) = (
        input["owner"].as_str(),
        input["repo"].as_str(),
        input["skillName"].as_str(),
    ) else {
        return invalid_body(headers);
    };
    if !skill_bundle::valid_name(skill) {
        return err(
            StatusCode::BAD_REQUEST,
            &format!(
                "Invalid skill name \"{skill}\". Names must start with alphanumeric and contain only letters, numbers, hyphens, and underscores."
            ),
            headers,
        );
    }
    let timeout = std::time::Duration::from_secs(30);
    let bundle =
        match skill_bundle::download_skills_sh(skills_base(&request), owner, repo, skill, timeout)
            .await
        {
            Ok(Some(bundle)) if !bundle.files.is_empty() => bundle,
            Ok(_) => {
                return err(
                    StatusCode::NOT_FOUND,
                    &missing_skill(owner, repo, skill),
                    headers,
                );
            }
            Err(failure) => {
                return err(
                    upstream_status(&failure),
                    &upstream_message(&failure, timeout),
                    headers,
                );
            }
        };
    let count = bundle.files.len();
    let mut files = Vec::with_capacity(count);
    let mut markdown = String::new();
    for (path, bytes) in bundle.files {
        if let Err(reason) = registry_path_issue(&path) {
            return err(
                StatusCode::BAD_REQUEST,
                &format!("Invalid file path \"{path}\". {reason}"),
                headers,
            );
        }
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => return non_text_file(headers),
        };
        let segments = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        add_skill_file_node(&mut files, &segments, &content);
        if path == "SKILL.md" {
            markdown = content;
        }
    }
    store_registry_skill(
        pool, &scope, headers, &input, owner, repo, skill, skill, files, markdown, count,
    )
    .await
}

pub(in crate::units) async fn import_registry_skill(
    pool: &PgPool,
    request: Request,
    input: Value,
) -> Response {
    let headers = request.headers();
    let scope = match StoredScope::require(pool, &request, headers).await {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let (Some(owner), Some(repo), Some(skill)) = (
        input["owner"].as_str(),
        input["repo"].as_str(),
        input["skillName"].as_str(),
    ) else {
        return invalid_body(headers);
    };
    let (api, raw) = skills_registry_github(&request);
    let bundle = match skill_bundle::download_github(api, raw, owner, repo, skill).await {
        Ok(bundle) => bundle,
        Err((status, message)) => return err(status, &message, headers),
    };
    let skill_bundle::Bundle {
        id: fallback_id,
        files: bundle_files,
        ..
    } = bundle;
    let count = bundle_files.len();
    let mut files = Vec::with_capacity(count);
    let mut markdown = String::new();
    for (path, bytes) in bundle_files {
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => return non_text_file(headers),
        };
        let segments = path.split('/').collect::<Vec<_>>();
        add_skill_file_node(&mut files, &segments, &content);
        if path == "SKILL.md" {
            markdown = content;
        }
    }
    store_registry_skill(
        pool,
        &scope,
        headers,
        &input,
        owner,
        repo,
        skill,
        &fallback_id,
        files,
        markdown,
        count,
    )
    .await
}

async fn store_registry_skill(
    pool: &PgPool,
    scope: &StoredScope,
    headers: &HeaderMap,
    input: &Value,
    owner: &str,
    repo: &str,
    skill: &str,
    fallback_id: &str,
    files: Vec<Value>,
    markdown: String,
    count: usize,
) -> Response {
    let (frontmatter, instructions) = match parse_skill_frontmatter(&markdown) {
        Ok(parsed) => parsed,
        Err(message) => return err(StatusCode::INTERNAL_SERVER_ERROR, message, headers),
    };
    let name = frontmatter
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback_id);
    let description = frontmatter
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Imported from {owner}/{repo}"));
    let slug = slug(name);
    let id = if slug.is_empty() { fallback_id } else { &slug };
    let visibility = input["visibility"].as_str().unwrap_or("private");
    let mut config = json!({"name":name,"description":description,
        "instructions":if instructions.is_empty() {&description} else {&instructions},
        "metadata":{"origin":{"type":"skills-sh","owner":owner,"repo":repo,"skillName":skill}}});
    config["files"] = Value::Array(files);
    index_files(&mut config);
    match insert_skill(pool, scope, id, visibility, &config).await {
        Ok(true) => native_json(
            StatusCode::OK,
            json!({"storedSkillId":id,"name":name,"filesWritten":count}),
            headers,
        ),
        Ok(false) => err(
            StatusCode::CONFLICT,
            format!("Skill with id \"{id}\" already exists."),
            headers,
        ),
        Err(_) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Error installing registry skill",
            headers,
        ),
    }
}

fn non_text_file(headers: &HeaderMap) -> Response {
    err(
        StatusCode::BAD_REQUEST,
        "Registry skill contains a non-text file",
        headers,
    )
}

fn registry_path_issue(path: &str) -> Result<(), &'static str> {
    let absolute = path.starts_with(['/', '\\'])
        || path.as_bytes().get(1).is_some_and(|byte| *byte == b':')
            && path.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    if absolute {
        return Err("Absolute paths are not allowed.");
    }
    if path
        .split(['/', '\\'])
        .any(|segment| matches!(segment, "." | ".."))
    {
        return Err("Path traversal is not allowed.");
    }
    Ok(())
}

fn missing_skill(owner: &str, repo: &str, skill: &str) -> String {
    format!("Could not find skill \"{skill}\" in {owner}/{repo}.")
}
