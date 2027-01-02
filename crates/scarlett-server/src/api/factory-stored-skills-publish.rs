use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

fn normalize_absolute(path: &Path, base: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        base.join(path)
    };
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::RootDir => out.push("/"),
            Component::CurDir => {}
            Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                }
            }
            Component::Normal(part) => out.push(part),
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
        }
    }
    out
}

fn skill_mime(path: &str) -> Option<&'static str> {
    let ext = path.rsplit_once('.')?.1.to_ascii_lowercase();
    match ext.as_str() {
        "md" => Some("text/markdown"),
        "txt" => Some("text/plain"),
        "json" => Some("application/json"),
        "yaml" => Some("text/yaml"),
        "yml" => Some("text/yaml"),
        "sh" => Some("text/x-shellscript"),
        "py" => Some("text/x-python"),
        "js" => Some("text/javascript"),
        "ts" => Some("text/typescript"),
        "html" => Some("text/html"),
        "css" => Some("text/css"),
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "jpeg" => Some("image/jpeg"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

const SKILL_MAX_FILE_COUNT: usize = 4096;
const SKILL_MAX_DIR_DEPTH: usize = 32;
const SKILL_MAX_FILE_SIZE: u64 = 8 * 1024 * 1024;

fn collect_skill_files(
    root: &Path,
    current: &Path,
    files: &mut Vec<(String, Vec<u8>)>,
) -> std::io::Result<()> {
    let mut directories = vec![(current.to_path_buf(), 0_usize)];
    while let Some((current, depth)) = directories.pop() {
        if depth >= SKILL_MAX_DIR_DEPTH {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "skill directory nesting is too deep",
            ));
        }
        for entry in fs::read_dir(&current)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "skill files must not be symbolic links",
                ));
            }
            if file_type.is_dir() {
                directories.push((path, depth + 1));
            } else {
                if files.len() >= SKILL_MAX_FILE_COUNT {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "skill has too many files",
                    ));
                }
                if entry.metadata()?.len() > SKILL_MAX_FILE_SIZE {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "skill file is too large",
                    ));
                }
                let relative = path
                    .strip_prefix(root)
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .replace(std::path::MAIN_SEPARATOR, "/");
                files.push((relative, fs::read(path)?));
            }
        }
    }
    Ok(())
}

pub(super) fn add_skill_file_node(nodes: &mut Vec<Value>, segments: &[&str], content: &str) {
    if segments.is_empty() {
        return;
    }
    if segments.len() == 1 {
        nodes.push(json!({"name":segments[0],"type":"file","content":content}));
        return;
    }
    let index = nodes
        .iter()
        .position(|node| {
            node.get("type").and_then(Value::as_str) == Some("folder")
                && node.get("name").and_then(Value::as_str) == Some(segments[0])
        })
        .unwrap_or_else(|| {
            nodes.push(json!({"name":segments[0],"type":"folder","children":[]}));
            nodes.len() - 1
        });
    if let Some(children) = nodes[index]
        .get_mut("children")
        .and_then(Value::as_array_mut)
    {
        add_skill_file_node(children, &segments[1..], content);
    }
}

fn sort_skill_file_nodes(nodes: &mut [Value]) {
    for node in nodes.iter_mut() {
        if let Some(children) = node.get_mut("children").and_then(Value::as_array_mut) {
            sort_skill_file_nodes(children);
        }
    }
    nodes.sort_by(|left, right| {
        let left_is_file = left.get("type").and_then(Value::as_str) == Some("file");
        let right_is_file = right.get("type").and_then(Value::as_str) == Some("file");
        right_is_file.cmp(&left_is_file).then_with(|| {
            left.get("name")
                .and_then(Value::as_str)
                .cmp(&right.get("name").and_then(Value::as_str))
        })
    });
}

pub(super) type Frontmatter = serde_json::Map<String, Value>;

fn split_frontmatter(content: &str) -> Option<(String, String, &str)> {
    let rest = content.strip_prefix("---")?;
    if rest.starts_with('-') {
        return None;
    }
    let line_end = rest.find('\n').unwrap_or(rest.len());
    let language = rest[..line_end].trim().to_lowercase();
    let rest = if language.is_empty() {
        rest
    } else {
        &rest[line_end..]
    };
    let close = rest.match_indices("\n---").find_map(|(start, close)| {
        let after = rest[start + close.len()..].trim_start_matches([' ', '\t']);
        (after.is_empty() || after.starts_with(['\n', '\r'])).then_some((start, after))
    });
    let (block, body) = close.map_or((rest, ""), |(start, after)| (&rest[..start], after));
    Some((language, block.replace("\r\n", "\n"), body))
}

pub(super) fn parse_skill_frontmatter(content: &str) -> Result<(Frontmatter, String), String> {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    let Some((language, block, body)) = split_frontmatter(content) else {
        return Ok((Frontmatter::new(), content.trim().to_owned()));
    };
    let body = body.trim().to_owned();
    if block
        .lines()
        .all(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
    {
        return Ok((Frontmatter::new(), body));
    }
    let data = match language.as_str() {
        "" | "yaml" | "yml" => crate::units::factory_skill_yaml::decode(&block),
        "json" => serde_json::from_str(&block).ok(),
        "js" | "javascript" => return Err("JavaScript frontmatter is not supported".to_owned()),
        _ => {
            return Err(format!(
                "Frontmatter language \"{language}\" is not supported"
            ));
        }
    };
    match data {
        Some(Value::Object(data)) => Ok((data, body)),
        Some(Value::Null) => Ok((Frontmatter::new(), body)),
        Some(_) => Err("Frontmatter must be a mapping of fields".to_owned()),
        None => Err("Frontmatter could not be parsed".to_owned()),
    }
}

fn subdirectory_paths(paths: &[String], directory: &str) -> Vec<String> {
    let prefix = format!("{directory}/");
    paths
        .iter()
        .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
        .collect()
}

pub(super) async fn publish_skill(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let input = match read_body(request, headers).await {
        Ok(value)
            if value
                .as_object()
                .is_some_and(|fields| fields.keys().all(|key| key == "skillPath")) =>
        {
            value
        }
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let Some(skill_path) = input.get("skillPath").and_then(Value::as_str) else {
        return invalid_body(headers);
    };
    let cwd = match std::env::current_dir() {
        Ok(path) => path,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let base = match std::env::var_os("SKILLS_BASE_DIR") {
        Some(path) => PathBuf::from(path),
        None => cwd.clone(),
    };
    let allowed_base = normalize_absolute(&base, &cwd);
    let path = normalize_absolute(Path::new(skill_path), &cwd);
    if path != allowed_base && !path.starts_with(&allowed_base) {
        return err(
            StatusCode::BAD_REQUEST,
            format!(
                "skillPath must be within the allowed directory: {}",
                allowed_base.display()
            ),
            headers,
        );
    }
    let allowed_base = match fs::canonicalize(&allowed_base) {
        Ok(path) => path,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let path = match fs::canonicalize(&path) {
        Ok(path) if path.starts_with(&allowed_base) => path,
        Ok(_) => {
            return err(
                StatusCode::BAD_REQUEST,
                format!(
                    "skillPath must be within the allowed directory: {}",
                    allowed_base.display()
                ),
                headers,
            );
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return err(
                StatusCode::BAD_REQUEST,
                format!(
                    "skillPath does not exist on the server filesystem: {}. Create the skill directory (with a SKILL.md) before publishing, or use a skill that was materialized to disk.",
                    path.display()
                ),
                headers,
            );
        }
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let metadata = match fs::metadata(&path) {
        Ok(v) => v,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return err(
                StatusCode::BAD_REQUEST,
                format!(
                    "skillPath does not exist on the server filesystem: {}. Create the skill directory (with a SKILL.md) before publishing, or use a skill that was materialized to disk.",
                    path.display()
                ),
                headers,
            );
        }
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !metadata.is_dir() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("skillPath is not a directory: {}", path.display()),
            headers,
        );
    }
    if fs::metadata(path.join("SKILL.md")).is_err() {
        return err(
            StatusCode::BAD_REQUEST,
            format!("skillPath is missing SKILL.md: {}", path.display()),
            headers,
        );
    }
    let file_root = path.clone();
    let raw_files = match tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        collect_skill_files(&file_root, &file_root, &mut files).map(|()| files)
    })
    .await
    {
        Ok(Ok(files)) => files,
        _ => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let mut tree_entries = serde_json::Map::new();
    let mut blobs = BTreeMap::<String, (String, usize, Option<&'static str>)>::new();
    let mut file_nodes = Vec::new();
    let mut paths = Vec::new();
    let mut skill_md = None;
    for (relative, raw) in raw_files {
        let mime = skill_mime(&relative);
        let binary = mime.is_some_and(|mime| {
            !mime.starts_with("text/") && mime != "application/json" && mime != "image/svg+xml"
        });
        let content = if binary {
            BASE64.encode(&raw)
        } else {
            String::from_utf8_lossy(&raw).into_owned()
        };
        if relative == "SKILL.md" {
            skill_md = Some(content.clone());
        }
        let hashed = if binary {
            raw
        } else {
            content.as_bytes().to_vec()
        };
        let size = hashed.len();
        let hash = Sha256::digest(&hashed)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        let mut entry = json!({"blobHash":hash,"size":size});
        if let Some(mime) = mime {
            entry["mimeType"] = json!(mime);
        }
        if binary {
            entry["encoding"] = json!("base64");
        }
        tree_entries.insert(relative.clone(), entry);
        blobs.entry(hash).or_insert((content.clone(), size, mime));
        paths.push(relative.clone());
        let segments = relative
            .split('/')
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>();
        add_skill_file_node(&mut file_nodes, &segments, &content);
    }
    sort_skill_file_nodes(&mut file_nodes);
    let Some(skill_md) = skill_md else {
        return err(
            StatusCode::BAD_REQUEST,
            format!("skillPath is missing SKILL.md: {}", path.display()),
            headers,
        );
    };
    let (frontmatter, instructions) = match parse_skill_frontmatter(&skill_md) {
        Ok(parsed) => parsed,
        Err(message) => return err(StatusCode::INTERNAL_SERVER_ERROR, message, headers),
    };
    let mut snapshot = serde_json::Map::new();
    for key in [
        "name",
        "description",
        "license",
        "compatibility",
        "metadata",
    ] {
        if let Some(value) = frontmatter.get(key) {
            snapshot.insert(key.to_string(), value.clone());
        }
    }
    snapshot.insert("instructions".to_string(), json!(instructions));
    for (dir, key) in [
        ("references", "references"),
        ("scripts", "scripts"),
        ("assets", "assets"),
    ] {
        let values = subdirectory_paths(&paths, dir);
        if !values.is_empty() {
            snapshot.insert(key.to_string(), json!(values));
        }
    }
    let prepared = Prepared {
        tree: json!({"entries":tree_entries}),
        files: json!(file_nodes),
        snapshot,
        blobs,
    };
    match write_published(pool, scope, id, prepared, headers).await {
        Ok(published) => native_json(StatusCode::OK, published, headers),
        Err(refused) => refused,
    }
}

type Blobs = BTreeMap<String, (String, usize, Option<&'static str>)>;

struct Prepared {
    tree: Value,
    files: Value,
    snapshot: serde_json::Map<String, Value>,
    blobs: Blobs,
}

async fn write_published(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    prepared: Prepared,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let failed = |error: sqlx::Error| storage_failure(&error, headers);
    let mut tx = pool.begin().await.map_err(failed)?;
    let current = writable_skill(&mut tx, scope, id, StoredAction::Edit, headers).await?;
    let mut config = obj();
    let fields = SKILL_FIELDS.into_iter().chain(["tree"]);
    for key in fields.clone() {
        if let Some(value) = current.get(key) {
            config[key] = value.clone();
        }
    }
    for (key, value) in prepared.snapshot {
        config[key] = value;
    }
    config["tree"] = prepared.tree;
    config["files"] = prepared.files;
    for (hash, (content, size, mime)) in prepared.blobs {
        sqlx::query("INSERT INTO scarlett_skill_blobs(hash,content,size,\"mimeType\",\"createdAt\") VALUES($1,$2,$3,$4,now()) ON CONFLICT(hash) DO NOTHING")
            .bind(hash)
            .bind(content)
            .bind(i64::try_from(size).unwrap_or(i64::MAX))
            .bind(mime)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
    }
    let changed = fields
        .filter(|field| config.get(*field) != current.get(*field))
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        let message = format!("Updated {}", changed.join(", "));
        create_skill_version(&mut *tx, scope, id, &config, json!(changed), Some(&message))
            .await
            .map_err(failed)?;
    }
    sqlx::query(
        r#"UPDATE scarlett_skills SET status='published',"updatedAt"=now(),"activeVersionId"=COALESCE(
               (SELECT v.id FROM scarlett_skill_versions v WHERE v."skillId"=$1 AND v.org_id=$2
                AND v.project_id=$3::uuid ORDER BY v."versionNumber" DESC LIMIT 1),"activeVersionId")
           WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid"#,
    )
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(&mut *tx)
    .await
    .map_err(failed)?;
    let published = resolved_skill(&mut *tx, scope, id)
        .await
        .map_err(failed)?
        .ok_or_else(|| missing(id, headers))?;
    tx.commit().await.map_err(failed)?;
    Ok(published)
}
