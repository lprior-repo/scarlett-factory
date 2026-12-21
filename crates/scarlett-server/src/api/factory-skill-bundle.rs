use super::{StatusCode, UpstreamError, encode_uri_component, registry_bytes};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{collections::HashSet, time::Duration};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Download {
    skill_id: String,
    owner: Option<String>,
    repo: Option<String>,
    branch: Option<String>,
    files: Vec<File>,
}

#[derive(Deserialize)]
struct File {
    path: String,
    encoding: String,
    content: String,
}

pub(in crate::units) struct Bundle {
    pub id: String,
    pub branch: Option<String>,
    pub files: Vec<(String, Vec<u8>)>,
}

pub(in crate::units) fn valid_name(name: &str) -> bool {
    name.len() <= 255
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(in crate::units) async fn download(
    base: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<Bundle, (StatusCode, String)> {
    if [owner, repo, name]
        .iter()
        .any(|v| matches!(*v, "" | "." | "..") || v.len() > 255)
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid skill coordinates".into()));
    }
    let url = format!(
        "{base}/api/skills/{}/{}/{}/files",
        encode_uri_component(owner),
        encode_uri_component(repo),
        encode_uri_component(name)
    );
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            format!("Could not find skill \"{name}\" in {owner}/{repo}."),
        )
    };
    let bytes = match registry_bytes(&url, Duration::from_secs(30)).await {
        Ok(bytes) => bytes,
        Err(UpstreamError::Status(StatusCode::NOT_FOUND)) => return Err(missing()),
        Err(_) => return Err((StatusCode::BAD_GATEWAY, "Skills API unavailable".into())),
    };
    let bundle: Download = serde_json::from_slice(&bytes)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "Invalid skill bundle".to_owned()))?;
    if bundle.files.is_empty() {
        return Err(missing());
    }
    if bundle.files.len() > 1024
        || bundle
            .owner
            .as_ref()
            .is_some_and(|bundle_owner| !bundle_owner.eq_ignore_ascii_case(owner))
        || bundle
            .repo
            .as_ref()
            .is_some_and(|bundle_repo| !bundle_repo.eq_ignore_ascii_case(repo))
        || !valid_name(&bundle.skill_id)
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid skill bundle".into()));
    }
    Ok(Bundle {
        id: bundle.skill_id,
        branch: bundle.branch,
        files: decode(bundle.files)
            .map_err(|message| (StatusCode::BAD_REQUEST, message.to_owned()))?,
    })
}

fn decode(files: Vec<File>) -> Result<Vec<(String, Vec<u8>)>, &'static str> {
    let mut decoded = Vec::with_capacity(files.len());
    let mut paths = HashSet::new();
    let mut folders = HashSet::new();
    for file in &files {
        let path = file.path.as_str();
        if path.len() > 1024
            || path.contains([':', '\0', '\\'])
            || folders.contains(path)
            || path
                .split('/')
                .enumerate()
                .any(|(depth, segment)| matches!(segment, "" | "." | "..") || depth >= 32)
        {
            return Err("Invalid skill file path");
        }
        for (offset, _) in path.match_indices('/') {
            let prefix = &path[..offset];
            if paths.contains(prefix) {
                return Err("Invalid skill file path");
            }
            folders.insert(prefix);
        }
        if !paths.insert(path) {
            return Err("Duplicate skill file path");
        }
    }
    for file in files {
        let bytes = match file.encoding.as_str() {
            "utf-8" => file.content.into_bytes(),
            "base64" => STANDARD
                .decode(file.content)
                .map_err(|_| "Invalid base64 skill file")?,
            _ => return Err("Invalid skill file encoding"),
        };
        decoded.push((file.path, bytes));
    }
    Ok(decoded)
}
