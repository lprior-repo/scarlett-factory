use super::*;
use crate::units::factory_mastra_api_workspaces::{
    UpstreamError, encode_uri_component, registry_bytes, skills_base,
};
use serde::Deserialize;
use std::{collections::HashSet, sync::Arc, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bundle {
    skill_id: String,
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    path: String,
    encoding: String,
    content: String,
}

fn file_tree(files: Vec<File>) -> Result<(Vec<Value>, String), &'static str> {
    let mut nodes = Vec::new();
    let mut markdown = String::new();
    let mut paths = HashSet::new();
    let mut folders = HashSet::new();
    for file in files {
        let path = file.path.replace('\\', "/");
        if path.len() > 1024 || path.contains([':', '\0']) || folders.contains(&path) {
            return Err("Invalid skill file path");
        }
        let mut segments = Vec::new();
        for segment in path.split('/') {
            if matches!(segment, "" | "." | "..") || segments.len() >= 32 {
                return Err("Invalid skill file path");
            }
            segments.push(segment);
        }
        for (offset, _) in path.match_indices('/') {
            let prefix = &path[..offset];
            if paths.contains(prefix) {
                return Err("Invalid skill file path");
            }
            folders.insert(prefix.to_owned());
        }
        let content = match file.encoding.as_str() {
            "utf-8" => file.content,
            "base64" => {
                let bytes = BASE64
                    .decode(file.content)
                    .map_err(|_| "Invalid base64 skill file")?;
                String::from_utf8_lossy(&bytes).into_owned()
            }
            _ => return Err("Invalid skill file encoding"),
        };
        add_skill_file_node(&mut nodes, &segments, &content);
        if path == "SKILL.md" {
            markdown = content;
        }
        if !paths.insert(path) {
            return Err("Duplicate skill file path");
        }
    }
    Ok((nodes, markdown))
}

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
    if [owner, repo, skill]
        .iter()
        .any(|v| matches!(*v, "" | "." | ".."))
    {
        return err(
            StatusCode::BAD_REQUEST,
            "Invalid skill coordinates",
            headers,
        );
    }
    let url = format!(
        "{}/api/skills/{}/{}/{}/files",
        skills_base(&request),
        encode_uri_component(owner),
        encode_uri_component(repo),
        encode_uri_component(skill)
    );
    let missing = || {
        err(
            StatusCode::NOT_FOUND,
            format!("Could not find skill \"{skill}\" in {owner}/{repo}."),
            headers,
        )
    };
    let bundle = match registry_bytes(&url, Duration::from_secs(30)).await {
        Ok(bytes) => serde_json::from_slice::<Bundle>(&bytes),
        Err(UpstreamError::Status(StatusCode::NOT_FOUND)) => return missing(),
        Err(_) => return err(StatusCode::BAD_GATEWAY, "Skills API unavailable", headers),
    };
    let Ok(bundle) = bundle else {
        return err(StatusCode::BAD_GATEWAY, "Invalid skill bundle", headers);
    };
    let count = bundle.files.len();
    if count == 0 {
        return missing();
    }
    if count > 1024
        || !bundle
            .skill_id
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !bundle
            .skill_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return err(StatusCode::BAD_REQUEST, "Invalid skill bundle", headers);
    }
    let (files, markdown) = match file_tree(bundle.files) {
        Ok(value) => value,
        Err(message) => return err(StatusCode::BAD_REQUEST, message, headers),
    };
    let (frontmatter, instructions) = parse_skill_frontmatter(&markdown);
    let name = frontmatter
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&bundle.skill_id);
    let description = frontmatter
        .get("description")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Imported from {owner}/{repo}"));
    let slug = slug(name);
    let id = if slug.is_empty() {
        &bundle.skill_id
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
