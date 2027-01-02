use super::{
    StatusCode, UpstreamError, encode_uri_component, preview_content, registry_bytes,
    skills_sh_bytes,
};
use scarlett_core::domain::js_text::js_units;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

const GITHUB_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_TREE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TREE_ENTRIES: usize = 16_384;
const MAX_SKILL_FILES: usize = 256;
const MAX_SKILL_BYTES: usize = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Repository {
    default_branch: String,
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
}

#[derive(Deserialize)]
struct Tree {
    truncated: bool,
    tree: Vec<TreeEntry>,
}

#[derive(Deserialize)]
struct TreeEntry {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<usize>,
}

pub(in crate::units) struct Bundle {
    pub id: String,
    pub branch: Option<String>,
    pub files: Vec<(String, Vec<u8>)>,
}

struct ResolvedSkill {
    branch: String,
    commit: String,
    prefix: String,
    skill_name: String,
    files: Vec<(String, String, Option<usize>)>,
}

pub(in crate::units) enum PreviewError {
    Missing,
    Empty,
    Upstream(UpstreamError),
}

#[derive(Deserialize)]
struct SkillsShFiles {
    files: Vec<SkillsShFile>,
}

#[derive(Deserialize)]
struct SkillsShFile {
    path: String,
    contents: String,
}

pub(in crate::units) async fn download_skills_sh(
    base: &str,
    owner: &str,
    repo: &str,
    name: &str,
    timeout: Duration,
) -> Result<Option<Bundle>, UpstreamError> {
    let url = format!(
        "{base}/api/download/{}/{}/{}",
        encode_uri_component(owner),
        encode_uri_component(repo),
        encode_uri_component(name)
    );
    let bytes = match skills_sh_bytes(&url, timeout).await {
        Ok(bytes) => bytes,
        Err(UpstreamError::Missing) => return Ok(None),
        Err(failure) => return Err(failure),
    };
    let SkillsShFiles { files } = serde_json::from_slice(&bytes)
        .map_err(|cause| UpstreamError::Failed(js_units(&cause.to_string())))?;
    let mut bundle = Bundle {
        id: name.to_owned(),
        branch: None,
        files: Vec::with_capacity(files.len()),
    };
    for file in files {
        bundle.files.push((file.path, file.contents.into_bytes()));
    }
    Ok(Some(bundle))
}

pub(in crate::units) async fn preview_skills_sh(
    base: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<String, PreviewError> {
    let bundle = download_skills_sh(base, owner, repo, name, Duration::from_secs(10))
        .await
        .map_err(PreviewError::Upstream)?;
    let Some(bundle) = bundle else {
        return Err(PreviewError::Missing);
    };
    let raw = bundle
        .files
        .iter()
        .find(|(path, _)| path == "SKILL.md")
        .map(|(_, contents)| String::from_utf8_lossy(contents).into_owned())
        .unwrap_or_default();
    let content = preview_content(&raw);
    if content.is_empty() {
        return Err(PreviewError::Empty);
    }
    Ok(content)
}

pub(in crate::units) fn valid_registry_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

pub(in crate::units) fn valid_registry_path(path: &str) -> Result<(), &'static str> {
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

pub(in crate::units) fn registry_slug(value: &str) -> String {
    let mut result = String::with_capacity(value.len());
    let mut dash = false;
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            result.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !result.is_empty() {
            result.push('-');
            dash = true;
        }
    }
    result.trim_end_matches('-').to_owned()
}

fn registry_failure(error: UpstreamError, timeout: Duration) -> (StatusCode, String) {
    match error {
        UpstreamError::Status(status) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "Skills API error: {} {}",
                status.as_u16(),
                status.canonical_reason().unwrap_or("")
            ),
        ),
        UpstreamError::Timeout => (
            StatusCode::GATEWAY_TIMEOUT,
            format!("Skills API timed out after {}s", timeout.as_secs()),
        ),
        UpstreamError::Failed(message) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "Skills API request failed: {}",
                String::from_utf16_lossy(&message)
            ),
        ),
        UpstreamError::Missing => (
            StatusCode::NOT_FOUND,
            "Skills API resource not found".to_string(),
        ),
    }
}

async fn download_registry(
    base: &str,
    owner: &str,
    repo: &str,
    name: &str,
    timeout: Duration,
) -> Result<Option<Vec<(String, String)>>, (StatusCode, String)> {
    let url = format!(
        "{base}/api/download/{}/{}/{}",
        encode_uri_component(owner),
        encode_uri_component(repo),
        encode_uri_component(name)
    );
    let bytes = match registry_bytes(&url, timeout).await {
        Ok(bytes) => bytes,
        Err(UpstreamError::Status(StatusCode::NOT_FOUND)) => return Ok(None),
        Err(error) => return Err(registry_failure(error, timeout)),
    };
    let data: Value = serde_json::from_slice(&bytes).map_err(|error| {
        (
            StatusCode::BAD_GATEWAY,
            format!("Skills API request failed: {error}"),
        )
    })?;
    let files = data["files"].as_array().ok_or((
        StatusCode::BAD_GATEWAY,
        "Skills API request failed: invalid response".to_owned(),
    ))?;
    files
        .iter()
        .map(|file| {
            let path = file["path"].as_str().ok_or((
                StatusCode::BAD_GATEWAY,
                "Skills API request failed: invalid response".to_owned(),
            ))?;
            let contents = file["contents"].as_str().ok_or((
                StatusCode::BAD_GATEWAY,
                "Skills API request failed: invalid response".to_owned(),
            ))?;
            Ok((path.to_owned(), contents.to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

fn registry_preview_content(raw: &str) -> String {
    let without_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let stripped = without_bom
        .strip_prefix("---\n")
        .or_else(|| without_bom.strip_prefix("---\r\n"))
        .and_then(|rest| {
            let mut offset = 0;
            for line in rest.split_inclusive('\n') {
                let delimiter = line.trim_end_matches(['\r', '\n']);
                if delimiter.trim_end_matches([' ', '\t']) == "---" && offset > 0 {
                    return Some(&rest[offset + line.len()..]);
                }
                offset += line.len();
            }
            let delimiter = rest.trim_end_matches(['\r', '\n']);
            (offset > 0 && delimiter.trim_end_matches([' ', '\t']) == "---").then_some("")
        })
        .unwrap_or(without_bom);
    let content = stripped.trim();
    if content.is_empty() {
        raw.to_owned()
    } else {
        content.to_owned()
    }
}

fn registry_frontmatter(raw: &str) -> Option<(Vec<(String, String)>, &str)> {
    let first_end = raw.find('\n')?;
    if raw[..first_end].trim_end_matches('\r') != "---" {
        return None;
    }
    let metadata_start = first_end + 1;
    let mut offset = metadata_start;
    let mut closing = None;
    for line in raw[metadata_start..].split_inclusive('\n') {
        if line.trim_end_matches(['\r', '\n']) == "---" && offset > metadata_start {
            let metadata_end = offset;
            let body_start = offset + line.len();
            closing = Some((metadata_end, body_start));
            break;
        }
        offset += line.len();
    }
    let (metadata_end, body_start) = closing?;
    let metadata = raw[metadata_start..metadata_end]
        .split_inclusive('\n')
        .filter_map(|line| {
            let line = line.trim_end_matches(['\r', '\n']);
            let (key, value) = line.split_once(':')?;
            let key = key.trim_end();
            if key.is_empty()
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return None;
            }
            let value = value.trim();
            let value = if value.len() > 1
                && matches!(value.as_bytes()[0], b'\'' | b'"')
                && matches!(value.as_bytes()[value.len() - 1], b'\'' | b'"')
            {
                &value[1..value.len() - 1]
            } else {
                value
            };
            Some((key.to_owned(), value.to_owned()))
        })
        .collect();
    Some((metadata, &raw[body_start..]))
}

pub(in crate::units) fn registry_snapshot(
    files: &[(String, String)],
) -> (Option<String>, Option<String>, String) {
    let Some((_, raw)) = files.iter().find(|(path, _)| path == "SKILL.md") else {
        return (None, None, String::new());
    };
    let Some((metadata, body)) = registry_frontmatter(raw) else {
        return (None, None, raw.trim().to_owned());
    };
    let field = |name: &str| {
        metadata
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    (field("name"), field("description"), body.trim().to_owned())
}

pub(in crate::units) async fn preview_registry(
    base: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<String, (StatusCode, String)> {
    let files = download_registry(base, owner, repo, name, Duration::from_secs(10)).await?;
    let Some(files) = files else {
        return Err((
            StatusCode::NOT_FOUND,
            format!("Could not find skill \"{name}\" for {owner}/{repo}"),
        ));
    };
    let raw = files
        .iter()
        .find(|(path, _)| path == "SKILL.md")
        .map_or("", |(_, contents)| contents.as_str());
    let content = registry_preview_content(raw);
    if content.is_empty() {
        return Err((
            StatusCode::NOT_FOUND,
            format!("No content available for skill \"{name}\""),
        ));
    }
    Ok(content)
}

pub(in crate::units) async fn download_registry_files(
    base: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<Vec<(String, String)>, (StatusCode, String)> {
    let files = download_registry(base, owner, repo, name, Duration::from_secs(30)).await?;
    files
        .filter(|files| !files.is_empty())
        .ok_or_else(|| missing(owner, repo, name))
}

pub(in crate::units) fn registry_file_tree(
    files: &[(String, String)],
) -> Result<Vec<Value>, (StatusCode, String)> {
    let mut root = Vec::new();
    for (path, content) in files {
        if let Err(reason) = valid_registry_path(path) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("Invalid file path \"{path}\". {reason}"),
            ));
        }
        let segments = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect::<Vec<_>>();
        add_registry_file_node(&mut root, &segments, content);
    }
    Ok(root)
}

fn add_registry_file_node(nodes: &mut Vec<Value>, segments: &[&str], content: &str) {
    if segments.is_empty() {
        return;
    }
    if segments.len() == 1 {
        nodes.push(json!({"name":segments[0],"type":"file","content":content}));
        return;
    }
    let index = nodes
        .iter()
        .position(|node| node["type"] == "folder" && node["name"] == segments[0])
        .unwrap_or_else(|| {
            nodes.push(json!({"name":segments[0],"type":"folder","children":[]}));
            nodes.len() - 1
        });
    if let Some(children) = nodes[index]["children"].as_array_mut() {
        add_registry_file_node(children, &segments[1..], content);
    }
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

fn valid_coordinate(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn safe_path(path: &str) -> bool {
    path.len() <= 1024
        && !path.contains([':', '\0', '\\'])
        && path.split('/').enumerate().all(|(depth, segment)| {
            !segment.is_empty() && !matches!(segment, "." | "..") && depth < 32
        })
}

fn valid_skill_path(path: &str) -> bool {
    safe_path(path)
        && path.split('/').all(|segment| {
            segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        && path.rsplit('/').next().is_some_and(valid_name)
}

fn missing(owner: &str, repo: &str, name: &str) -> (StatusCode, String) {
    (
        StatusCode::NOT_FOUND,
        format!("Could not find skill \"{name}\" in {owner}/{repo}."),
    )
}

pub(in crate::units) async fn download_github(
    api: &str,
    raw: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<Bundle, (StatusCode, String)> {
    tokio::time::timeout(GITHUB_TIMEOUT, download_inner(api, raw, owner, repo, name))
        .await
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "GitHub skill download timed out".into(),
            )
        })?
}

pub(in crate::units) async fn preview_github(
    api: &str,
    raw: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<String, (StatusCode, String)> {
    tokio::time::timeout(GITHUB_TIMEOUT, preview_inner(api, raw, owner, repo, name))
        .await
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "GitHub skill preview timed out".into(),
            )
        })?
}

async fn download_inner(
    api: &str,
    raw: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<Bundle, (StatusCode, String)> {
    let resolved = resolve_skill(api, owner, repo, name).await?;
    if resolved.files.len() > MAX_SKILL_FILES {
        return Err((StatusCode::BAD_GATEWAY, "GitHub skill is too large".into()));
    }
    let mut total_bytes = 0usize;
    for (_, _, size) in &resolved.files {
        let Some(size) = size else {
            return Err((
                StatusCode::BAD_GATEWAY,
                "GitHub tree omitted file size".into(),
            ));
        };
        total_bytes = total_bytes
            .checked_add(*size)
            .filter(|total| *total <= MAX_SKILL_BYTES)
            .ok_or((StatusCode::BAD_GATEWAY, "GitHub skill is too large".into()))?;
    }
    let owner_path = encode_uri_component(owner);
    let repo_path = encode_uri_component(repo);
    let mut contents = Vec::with_capacity(resolved.files.len());
    let mut downloaded_bytes = 0usize;
    for (path, repository_path, _) in resolved.files {
        let encoded_path = repository_path
            .split('/')
            .map(encode_uri_component)
            .collect::<Vec<_>>()
            .join("/");
        let url = format!(
            "{raw}/{owner_path}/{repo_path}/{}/{}",
            resolved.commit, encoded_path
        );
        let bytes = registry_bytes(&url, GITHUB_TIMEOUT)
            .await
            .map_err(upstream_failure)?;
        downloaded_bytes = downloaded_bytes
            .checked_add(bytes.len())
            .filter(|total| *total <= MAX_SKILL_BYTES)
            .ok_or((StatusCode::BAD_GATEWAY, "GitHub skill is too large".into()))?;
        contents.push((path, bytes));
    }
    if resolved.prefix.is_empty() {
        let root_skill = contents
            .iter()
            .find(|(path, _)| path == "SKILL.md")
            .is_some_and(|(_, bytes)| skill_frontmatter_name_matches(bytes, &resolved.skill_name));
        if !root_skill {
            return Err(missing(owner, repo, name));
        }
    }
    Ok(Bundle {
        id: resolved.skill_name,
        branch: Some(resolved.branch),
        files: contents,
    })
}

async fn preview_inner(
    api: &str,
    raw: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<String, (StatusCode, String)> {
    let resolved = resolve_skill(api, owner, repo, name).await?;
    let Some((_, repository_path, size)) = resolved
        .files
        .iter()
        .find(|(path, _, _)| path == "SKILL.md")
    else {
        return Err(missing(owner, repo, name));
    };
    let Some(size) = size else {
        return Err((
            StatusCode::BAD_GATEWAY,
            "GitHub tree omitted file size".into(),
        ));
    };
    if *size > MAX_SKILL_BYTES {
        return Err((StatusCode::BAD_GATEWAY, "GitHub skill is too large".into()));
    }
    let owner_path = encode_uri_component(owner);
    let repo_path = encode_uri_component(repo);
    let encoded_path = repository_path
        .split('/')
        .map(encode_uri_component)
        .collect::<Vec<_>>()
        .join("/");
    let url = format!(
        "{raw}/{owner_path}/{repo_path}/{}/{}",
        resolved.commit, encoded_path
    );
    let bytes = registry_bytes(&url, GITHUB_TIMEOUT)
        .await
        .map_err(upstream_failure)?;
    if bytes.len() > MAX_SKILL_BYTES {
        return Err((StatusCode::BAD_GATEWAY, "GitHub skill is too large".into()));
    }
    let content = String::from_utf8(bytes).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "GitHub skill markdown is not valid UTF-8".into(),
        )
    })?;
    if resolved.prefix.is_empty()
        && !skill_frontmatter_name_matches(content.as_bytes(), &resolved.skill_name)
    {
        return Err(missing(owner, repo, name));
    }
    let body = preview_instructions(&content);
    if body.is_empty() {
        return Err(missing(owner, repo, name));
    }
    Ok(body.to_owned())
}

fn preview_instructions(content: &str) -> &str {
    let Some((first, mut tail)) = content.split_once('\n') else {
        return content.trim();
    };
    if first.trim_end_matches('\r') != "---" {
        return content.trim();
    }
    while let Some((line, after)) = tail.split_once('\n') {
        if line.trim_end_matches('\r') == "---" {
            return after.trim();
        }
        tail = after;
    }
    if tail.trim_end_matches('\r') == "---" {
        return "";
    }
    content.trim()
}

async fn resolve_skill(
    api: &str,
    owner: &str,
    repo: &str,
    name: &str,
) -> Result<ResolvedSkill, (StatusCode, String)> {
    if !valid_coordinate(owner) || !valid_coordinate(repo) || !valid_skill_path(name) {
        return Err((StatusCode::BAD_REQUEST, "Invalid skill coordinates".into()));
    }
    let owner_path = encode_uri_component(owner);
    let repo_path = encode_uri_component(repo);
    let repository_url = format!("{api}/repos/{owner_path}/{repo_path}");
    let repository_bytes = registry_bytes(&repository_url, GITHUB_TIMEOUT)
        .await
        .map_err(|failure| match failure {
            UpstreamError::Status(StatusCode::NOT_FOUND) => missing(owner, repo, name),
            failure => upstream_failure(failure),
        })?;
    let repository: Repository = serde_json::from_slice(&repository_bytes).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid GitHub repository response".into(),
        )
    })?;
    let branch = repository.default_branch.as_str();
    if branch.trim() != branch
        || branch.is_empty()
        || branch.len() > 255
        || branch.starts_with('/')
        || branch.ends_with('/')
        || branch
            .split('/')
            .any(|part| matches!(part, "" | "." | ".."))
        || branch.bytes().any(|byte| matches!(byte, b'\\' | b':' | 0))
    {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Invalid GitHub default branch".into(),
        ));
    }
    let branch = repository.default_branch;
    let branch_path = encode_uri_component(&branch);
    let commit_url = format!("{api}/repos/{owner_path}/{repo_path}/commits/{branch_path}");
    let commit_bytes = registry_bytes(&commit_url, GITHUB_TIMEOUT)
        .await
        .map_err(upstream_failure)?;
    let commit: Commit = serde_json::from_slice(&commit_bytes).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid GitHub commit response".into(),
        )
    })?;
    if !valid_sha(&commit.sha) {
        return Err((
            StatusCode::BAD_GATEWAY,
            "Invalid GitHub commit response".into(),
        ));
    }
    let tree_url = format!(
        "{api}/repos/{owner_path}/{repo_path}/git/trees/{}?recursive=1",
        commit.sha
    );
    let tree_bytes = registry_bytes(&tree_url, GITHUB_TIMEOUT)
        .await
        .map_err(upstream_failure)?;
    if tree_bytes.len() > MAX_TREE_BYTES {
        return Err((
            StatusCode::BAD_GATEWAY,
            "GitHub skill tree is too large".into(),
        ));
    }
    let tree: Tree = serde_json::from_slice(&tree_bytes).map_err(|_| {
        (
            StatusCode::BAD_GATEWAY,
            "Invalid GitHub tree response".into(),
        )
    })?;
    if tree.truncated || tree.tree.len() > MAX_TREE_ENTRIES {
        return Err((
            StatusCode::BAD_GATEWAY,
            "GitHub skill tree is too large".into(),
        ));
    }
    let skill_name = name.rsplit('/').next().unwrap_or(name).to_owned();
    let prefix = find_skill_prefix(&tree.tree, name, &skill_name, owner, repo)?;
    let mut files = tree
        .tree
        .into_iter()
        .filter_map(|entry| {
            let path = if prefix.is_empty() {
                entry.path.as_str()
            } else {
                entry.path.strip_prefix(&prefix)?.strip_prefix('/')?
            };
            if entry.kind == "blob"
                && matches!(entry.mode.as_str(), "100644" | "100755")
                && safe_path(&entry.path)
                && safe_path(path)
            {
                let path = path.to_owned();
                Some((path, entry.path, entry.size))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    files.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    if !files.iter().any(|(path, _, _)| path == "SKILL.md") {
        return Err(missing(owner, repo, name));
    }
    Ok(ResolvedSkill {
        branch,
        commit: commit.sha,
        prefix,
        skill_name,
        files,
    })
}
fn find_skill_prefix(
    entries: &[TreeEntry],
    requested_path: &str,
    name: &str,
    owner: &str,
    repo: &str,
) -> Result<String, (StatusCode, String)> {
    let mut candidates = entries
        .iter()
        .filter(|entry| {
            entry.path.ends_with("/SKILL.md")
                && entry
                    .path
                    .rsplit_once('/')
                    .is_some_and(|(parent, _)| parent.rsplit('/').next() == Some(name))
                && entry.kind == "blob"
                && matches!(entry.mode.as_str(), "100644" | "100755")
        })
        .filter_map(|entry| entry.path.strip_suffix("/SKILL.md"))
        .filter(|prefix| {
            safe_path(prefix)
                && if requested_path.contains('/') {
                    *prefix == requested_path
                } else {
                    prefix.rsplit('/').next() == Some(name)
                }
        })
        .map(str::to_owned)
        .collect::<Vec<_>>();
    candidates.sort_unstable();
    candidates.dedup();
    match candidates.as_slice() {
        [prefix] => Ok(prefix.clone()),
        [] => {
            let root_skill = !requested_path.contains('/')
                && entries.iter().any(|entry| {
                    entry.path == "SKILL.md"
                        && entry.kind == "blob"
                        && matches!(entry.mode.as_str(), "100644" | "100755")
                });
            if root_skill {
                Ok(String::new())
            } else {
                Err(missing(owner, repo, name))
            }
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            "Skill path is ambiguous in repository".into(),
        )),
    }
}

fn skill_frontmatter_name_matches(bytes: &[u8], expected: &str) -> bool {
    let Ok(content) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Some(frontmatter) = content
        .strip_prefix("---")
        .and_then(|content| content.split_once("\n---").map(|(metadata, _)| metadata))
    else {
        return false;
    };
    frontmatter.lines().any(|line| {
        !line.starts_with([' ', '\t'])
            && line.split_once(':').is_some_and(|(key, value)| {
                key.trim_end() == "name" && value.trim().trim_matches(['\'', '"']) == expected
            })
    })
}

fn upstream_failure(error: UpstreamError) -> (StatusCode, String) {
    match error {
        UpstreamError::Status(status) => (
            StatusCode::BAD_GATEWAY,
            format!("GitHub API error: {}", status.as_u16()),
        ),
        UpstreamError::Timeout => (StatusCode::BAD_GATEWAY, "GitHub request timed out".into()),
        UpstreamError::Missing => (StatusCode::BAD_GATEWAY, "GitHub API error: 404".into()),
        UpstreamError::Failed(message) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "GitHub request failed: {}",
                String::from_utf16_lossy(&message)
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        preview_content, registry_preview_content, registry_slug, registry_snapshot,
        skill_frontmatter_name_matches, valid_registry_path,
    };

    #[test]
    fn preview_frontmatter_fallback_matches_the_registry_contract() {
        let frontmatter = "---\nname: demo\n---\n";
        assert_eq!(preview_content(frontmatter), frontmatter);
        assert_eq!(preview_content("---\nname: demo\n---\nBody\n"), "Body");
        let frontmatter = "---\r\nname: demo\r\n---";
        assert_eq!(preview_content(frontmatter), frontmatter);
        assert_eq!(preview_content("---\nname: demo\n"), "---\nname: demo");
        assert_eq!(
            preview_content("\u{feff}---\nname: demo\n---\nBody"),
            "Body"
        );
    }

    #[test]
    fn registry_paths_reject_absolute_and_traversal_forms() {
        for path in ["/etc/passwd", "\\etc\\passwd", "C:/etc/passwd"] {
            assert_eq!(
                valid_registry_path(path),
                Err("Absolute paths are not allowed.")
            );
        }
        for path in ["../secret", "a/./b", "..\\secret"] {
            assert_eq!(
                valid_registry_path(path),
                Err("Path traversal is not allowed.")
            );
        }
        assert_eq!(valid_registry_path("references/readme.txt"), Ok(()));
    }

    #[test]
    fn registry_preview_and_slug_match_registry_contract() {
        assert_eq!(
            registry_preview_content("\u{feff}---\r\nname: c\r\n---\r\n\r\n# Use\r\n"),
            "# Use"
        );
        assert_eq!(
            registry_preview_content("---\nname: c\n---\n"),
            "---\nname: c\n---\n"
        );
        assert_eq!(registry_preview_content(""), "");
        assert_eq!(registry_preview_content("---\n---\nbody"), "---\n---\nbody");
        assert_eq!(
            registry_preview_content("---\nname: c\n---  \nbody"),
            "body"
        );
        assert_eq!(
            registry_preview_content("---\nname: c\n---"),
            "---\nname: c\n---"
        );
        assert_eq!(
            registry_snapshot(&[(
                "SKILL.md".to_owned(),
                "---\nname: c\n---  \nbody".to_owned(),
            )]),
            (None, None, "---\nname: c\n---  \nbody".to_owned())
        );
        assert_eq!(
            registry_snapshot(&[(
                "SKILL.md".to_owned(),
                "---\nname: c\ndescription: d\n---".to_owned(),
            )]),
            (Some("c".to_owned()), Some("d".to_owned()), String::new())
        );
        assert_eq!(
            registry_snapshot(&[(
                "SKILL.md".to_owned(),
                "---\nname: 'mixed\"\n---\nbody".to_owned(),
            )]),
            (Some("mixed".to_owned()), None, "body".to_owned())
        );
        assert_eq!(
            registry_snapshot(&[(
                "SKILL.md".to_owned(),
                "---\nname : spaced\n---\nbody".to_owned(),
            )]),
            (Some("spaced".to_owned()), None, "body".to_owned())
        );
        assert_eq!(
            registry_snapshot(&[(
                "SKILL.md".to_owned(),
                "---\r\nname: first\nname: \"Last Name\"\r\ndescription: 'Details'\r\n---\r\nBody\r\n".to_owned(),
            )]),
            (
                Some("Last Name".to_owned()),
                Some("Details".to_owned()),
                "Body".to_owned()
            )
        );
        assert_eq!(registry_slug(" Code  Review! "), "code-review");
    }

    #[test]
    fn root_skill_name_must_be_a_top_level_field() {
        assert!(skill_frontmatter_name_matches(
            b"---\r\nname: 'audit'\r\n---\r\nReview.\r\n",
            "audit",
        ));
        assert!(!skill_frontmatter_name_matches(
            b"---\nmetadata:\n  name: audit\n---\nReview.\n",
            "audit",
        ));
    }
}
