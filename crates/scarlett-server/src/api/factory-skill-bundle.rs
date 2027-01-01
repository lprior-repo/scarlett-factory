use super::{StatusCode, UpstreamError, encode_uri_component, registry_bytes, skills_sh_bytes};
use scarlett_core::domain::js_text::js_units;
use serde::Deserialize;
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
        bundle
            .files
            .push((file.path, file.contents.into_bytes()));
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
    let stripped = strip_frontmatter(&raw);
    let content = if stripped.trim().is_empty() {
        raw
    } else {
        stripped.trim().to_owned()
    };
    if content.is_empty() {
        return Err(PreviewError::Empty);
    }
    Ok(content)
}

fn strip_frontmatter(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let start = usize::from(bytes.first() == Some(&0xEF)
        && bytes.get(1) == Some(&0xBB)
        && bytes.get(2) == Some(&0xBF));
    let start = start * 3;
    let Some(rest) = raw.get(start..) else {
        return raw.to_owned();
    };
    let Some(after_open) = rest.strip_prefix("---") else {
        return raw.to_owned();
    };
    let Some(after_open) = after_open
        .strip_prefix("\r\n")
        .or_else(|| after_open.strip_prefix('\n'))
    else {
        return raw.to_owned();
    };
    let mut offset = 0;
    let mut previous_ended_line = false;
    for line in after_open.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let closing = previous_ended_line && body.trim_end_matches([' ', '\t']) == "---";
        previous_ended_line = line.ends_with('\n');
        offset += line.len();
        if closing {
            return after_open[offset..].to_owned();
        }
    }
    raw.to_owned()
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
        UpstreamError::Missing => (
            StatusCode::BAD_GATEWAY,
            "GitHub API error: 404".into(),
        ),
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
    use super::{skill_frontmatter_name_matches, strip_frontmatter};

    #[test]
    fn preview_frontmatter_fallback_matches_the_registry_contract() {
        assert_eq!(strip_frontmatter("---\nname: demo\n---\n"), "");
        assert_eq!(strip_frontmatter("---\nname: demo\n---\nBody\n"), "Body\n");
        assert_eq!(strip_frontmatter("---\r\nname: demo\r\n---"), "");
        assert_eq!(strip_frontmatter("---\nname: demo\n"), "---\nname: demo\n");
        assert_eq!(strip_frontmatter("\u{feff}---\nname: demo\n---\nBody"), "Body");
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
