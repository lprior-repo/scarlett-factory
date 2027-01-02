use super::publish::{add_skill_file_node, parse_skill_frontmatter};
use super::*;
use crate::units::factory_scarlett_api_workspaces::{skill_bundle, skills_registry_github};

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
    let count = bundle.files.len();
    let mut files = Vec::new();
    let mut markdown = String::new();
    for (path, bytes) in bundle.files {
        let content = match String::from_utf8(bytes) {
            Ok(content) => content,
            Err(_) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "Registry skill contains a non-text file",
                    headers,
                );
            }
        };
        let segments = path.split('/').collect::<Vec<_>>();
        add_skill_file_node(&mut files, &segments, &content);
        if path == "SKILL.md" {
            markdown = content.clone();
        }
    }
    let (frontmatter, instructions) = match parse_skill_frontmatter(&markdown) {
        Ok(parsed) => parsed,
        Err(message) => return err(StatusCode::INTERNAL_SERVER_ERROR, message, headers),
    };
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
    let id = if slug.is_empty() { &bundle.id } else { &slug };
    let visibility = input["visibility"].as_str().unwrap_or("private");
    let mut config = json!({"name":name,"description":description,
        "instructions":if instructions.is_empty() {&description} else {&instructions},
        "metadata":{"origin":{"type":"skills-sh","owner":owner,"repo":repo,"skillName":skill}}});
    config["files"] = Value::Array(files);
    index_files(&mut config);
    match insert_skill(pool, &scope, id, visibility, &config).await {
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
