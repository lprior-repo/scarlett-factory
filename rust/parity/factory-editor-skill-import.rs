use super::*;
use crate::units::factory_mastra_api_workspaces::{skill_bundle, skills_base};
use std::sync::Arc;

pub(in crate::units) async fn import_registry_skill(
    pool: &PgPool,
    request: Request,
    input: Value,
) -> Response {
    let headers = request.headers();
    let Some(readiness) = request.extensions().get::<Arc<Readiness>>() else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Skills storage domain is not available",
            headers,
        );
    };
    let (Some(owner), Some(repo), Some(skill)) = (
        input["owner"].as_str(),
        input["repo"].as_str(),
        input["skillName"].as_str(),
    ) else {
        return invalid_body(headers);
    };
    let bundle = match skill_bundle::download(skills_base(&request), owner, repo, skill).await {
        Ok(bundle) => bundle,
        Err((status, message)) => return err(status, &message, headers),
    };
    let count = bundle.files.len();
    let mut files = Vec::new();
    let mut markdown = String::new();
    for (path, bytes) in bundle.files {
        let content = String::from_utf8_lossy(&bytes);
        let segments = path.split('/').collect::<Vec<_>>();
        add_skill_file_node(&mut files, &segments, &content);
        if path == "SKILL.md" {
            markdown = content.into_owned();
        }
    }
    let (frontmatter, instructions) = parse_skill_frontmatter(&markdown);
    let name = frontmatter
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&bundle.id);
    let description = frontmatter
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Imported from {owner}/{repo}"));
    let slug = slug(name);
    let id = if slug.is_empty() {
        &bundle.id
    } else {
        &slug
    };
    let visibility = input["visibility"].as_str().unwrap_or("private");
    let mut config = json!({"name":name,"description":description,
        "instructions":if instructions.is_empty() {&description} else {&instructions},
        "metadata":{"origin":{"type":"skills-sh","owner":owner,"repo":repo,"skillName":skill}}});
    config["files"] = Value::Array(files);
    if ensure_tables(pool, readiness).await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Skills storage domain is not available",
            headers,
        );
    }
    match insert_skill(pool, id, visibility, &config).await {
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
