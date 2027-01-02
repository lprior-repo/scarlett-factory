use super::{StatusCode, UpstreamError, encode_uri_component, registry_bytes, skills_sh_bytes};
use scarlett_core::domain::js_text::js_units;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::time::Duration;

pub(in crate::units) struct Bundle {
    pub id: String,
    pub files: Vec<(String, Vec<u8>)>,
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
    let data: Value = serde_json::from_slice(&bytes)
        .map_err(|cause| UpstreamError::Failed(js_units(&cause.to_string())))?;
    let files = data["files"]
        .as_array()
        .ok_or_else(|| UpstreamError::Failed(js_units("invalid response")))?;
    let mut bundle = Bundle {
        id: name.to_owned(),
        files: Vec::with_capacity(files.len()),
    };
    for file in files {
        let path = file["path"]
            .as_str()
            .ok_or_else(|| UpstreamError::Failed(js_units("invalid response")))?;
        let contents = file["contents"]
            .as_str()
            .ok_or_else(|| UpstreamError::Failed(js_units("invalid response")))?;
        bundle
            .files
            .push((path.to_owned(), contents.as_bytes().to_vec()));
    }
    Ok(Some(bundle))
}

pub(in crate::units) fn valid_registry_name(name: &str) -> bool {
    name.len() <= 255
        && !name.is_empty()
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
    if path.is_empty()
        || path.len() > 1024
        || path.contains([':', '\0', '\\'])
        || path.split('/').any(|segment| segment.is_empty())
        || path.split('/').count() > 32
    {
        return Err("Path is not allowed.");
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
        UpstreamError::Missing => (
            StatusCode::BAD_GATEWAY,
            "Skills API error: 404 Not Found".to_owned(),
        ),
        UpstreamError::Failed(message) => (
            StatusCode::BAD_GATEWAY,
            format!(
                "Skills API request failed: {}",
                String::from_utf16_lossy(&message)
            ),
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
    let mut seen = HashSet::with_capacity(files.len());
    for (path, content) in files {
        if let Err(reason) = valid_registry_path(path) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("Invalid file path \"{path}\". {reason}"),
            ));
        }
        if !seen.insert(path.as_str()) {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("Duplicate file path \"{path}\"."),
            ));
        }
        let segments = path.split('/').collect::<Vec<_>>();
        add_registry_file_node(&mut root, &segments, content).map_err(|reason| {
            (
                StatusCode::BAD_REQUEST,
                format!("Invalid file path \"{path}\". {reason}"),
            )
        })?;
    }
    Ok(root)
}

fn add_registry_file_node(
    nodes: &mut Vec<Value>,
    segments: &[&str],
    content: &str,
) -> Result<(), &'static str> {
    let Some((name, rest)) = segments.split_first() else {
        return Err("Path is not allowed.");
    };
    if rest.is_empty() {
        if nodes.iter().any(|node| node["name"] == *name) {
            return Err("Path conflicts with an existing entry.");
        }
        nodes.push(json!({"name":name,"type":"file","content":content}));
        return Ok(());
    }
    let index = match nodes.iter().position(|node| node["name"] == *name) {
        Some(index) => {
            if nodes[index]["type"] != "folder" {
                return Err("Path conflicts with an existing entry.");
            }
            index
        }
        None => {
            nodes.push(json!({"name":name,"type":"folder","children":[]}));
            nodes.len() - 1
        }
    };
    let children = nodes[index]["children"]
        .as_array_mut()
        .ok_or("Path conflicts with an existing entry.")?;
    add_registry_file_node(children, rest, content)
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

fn missing(owner: &str, repo: &str, name: &str) -> (StatusCode, String) {
    (
        StatusCode::NOT_FOUND,
        format!("Could not find skill \"{name}\" in {owner}/{repo}."),
    )
}

#[cfg(test)]
mod tests {
    use super::{
        registry_file_tree, registry_preview_content, registry_slug, registry_snapshot,
        valid_registry_path,
    };

    #[test]
    fn registry_tree_rejects_duplicate_and_colliding_paths() {
        let files = |paths: &[&str]| {
            paths
                .iter()
                .map(|path| ((*path).to_owned(), "content".to_owned()))
                .collect::<Vec<_>>()
        };
        assert!(registry_file_tree(&files(&["SKILL.md", "SKILL.md"])).is_err());
        assert!(registry_file_tree(&files(&["references", "references/readme.txt"])).is_err());
        assert!(registry_file_tree(&files(&["references/readme.txt", "references"])).is_err());
        assert!(registry_file_tree(&files(&["references//readme.txt"])).is_err());
        assert!(registry_file_tree(&files(&["references/../readme.txt"])).is_err());
        assert!(registry_file_tree(&files(&["references/readme.txt"])).is_ok());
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
            (None, None, "body".to_owned())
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

}
