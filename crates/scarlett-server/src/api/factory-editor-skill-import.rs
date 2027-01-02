use super::*;
use crate::units::factory_scarlett_api_workspaces::{skill_bundle, skills_base};

pub(in crate::units) async fn import_registry_skill(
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
    let files = match skill_bundle::download_registry_files(
        skills_base(&request),
        owner,
        repo,
        skill,
    )
    .await
    {
        Ok(files) => files,
        Err((status, message)) => return err(status, &message, headers),
    };
    if !skill_bundle::valid_registry_name(skill) {
        return err(
            StatusCode::BAD_REQUEST,
            &format!(
                "Invalid skill name \"{skill}\". Names must start with alphanumeric and contain only letters, numbers, hyphens, and underscores."
            ),
            headers,
        );
    }
    let count = files.len();
    let tree = match skill_bundle::registry_file_tree(&files) {
        Ok(tree) => tree,
        Err((status, message)) => return err(status, &message, headers),
    };
    let (snapshot_name, snapshot_description, instructions) =
        skill_bundle::registry_snapshot(&files);
    let name = snapshot_name.as_deref().unwrap_or(skill);
    let description =
        snapshot_description.unwrap_or_else(|| format!("Imported from {owner}/{repo}"));
    let slug = skill_bundle::registry_slug(name);
    let id = if slug.is_empty() { skill } else { &slug };
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive skill ID from registry skill metadata.",
            headers,
        );
    }
    let visibility = input["visibility"].as_str().unwrap_or("private");
    let mut config = json!({"name":name,"description":description,
        "instructions":if instructions.is_empty() {&description} else {&instructions},
        "metadata":{"origin":{"type":"skills-sh","owner":owner,"repo":repo,"skillName":skill}}});
    config["files"] = Value::Array(tree);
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
