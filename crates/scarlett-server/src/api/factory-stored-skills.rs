use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

#[path = "factory-editor-skill-import.rs"]
mod registry_import;
pub(in crate::units) use registry_import::import_registry_skill;

async fn resolved_skill<'e>(
    executor: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query("SELECT to_jsonb(s) || jsonb_build_object('isFavorited',EXISTS(SELECT 1 FROM scarlett_favorites f WHERE f.\"userId\"=$2 AND f.\"entityType\"='skill' AND f.\"entityId\"=s.id)) AS parent,to_jsonb(v) AS version FROM scarlett_skills s LEFT JOIN scarlett_skill_versions v ON v.id=COALESCE(s.\"activeVersionId\",(SELECT x.id FROM scarlett_skill_versions x WHERE x.\"skillId\"=s.id ORDER BY x.\"versionNumber\" DESC LIMIT 1)) WHERE s.id=$1 AND (s.\"authorId\" IS NULL OR s.\"authorId\"=$2 OR s.visibility='public')").bind(id).bind(crate::units::factory_request_auth::LOCAL_USER_ID).fetch_optional(executor).await?;
    Ok(row.map(skill_record))
}

fn valid_skill_source(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let (kind, path_field) = match object.get("type").and_then(Value::as_str) {
        Some("external") => ("external", "packagePath"),
        Some("local") => ("local", "projectPath"),
        Some("managed") => ("managed", "legacyPath"),
        _ => return false,
    };
    object.len() == 2 && object.get(path_field).is_some_and(Value::is_string)
}

fn valid_skill_file(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object
        .keys()
        .any(|key| !["id", "name", "type", "content", "children"].contains(&key.as_str()))
        || !object.get("name").is_some_and(Value::is_string)
        || object.get("id").is_some_and(|value| !value.is_string())
        || object
            .get("content")
            .is_some_and(|value| !value.is_string())
    {
        return false;
    }
    matches!(
        object.get("type").and_then(Value::as_str),
        Some("file" | "folder")
    ) && object.get("children").is_none_or(|children| {
        children
            .as_array()
            .is_some_and(|items| items.iter().all(valid_skill_file))
    })
}

fn valid_skill_fields(
    value: &Value,
    required: &[&str],
    allowed: &[&str],
    nullable_author: bool,
) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    if object.keys().any(|key| !allowed.contains(&key.as_str()))
        || required.iter().any(|key| !object.contains_key(*key))
    {
        return false;
    }
    for field in [
        "id",
        "authorId",
        "name",
        "description",
        "instructions",
        "license",
    ] {
        if object.get(field).is_some_and(|value| {
            !value.is_string() && !(nullable_author && field == "authorId" && value.is_null())
        }) {
            return false;
        }
    }
    if object
        .get("visibility")
        .is_some_and(|value| !matches!(value.as_str(), Some("private" | "public")))
        || object
            .get("source")
            .is_some_and(|value| !valid_skill_source(value))
        || ["references", "scripts", "assets"].iter().any(|field| {
            object.get(*field).is_some_and(|value| {
                !value
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
        })
        || object.get("files").is_some_and(|value| {
            !value
                .as_array()
                .is_some_and(|items| items.iter().all(valid_skill_file))
        })
        || object
            .get("metadata")
            .is_some_and(|value| !value.is_object())
    {
        return false;
    }
    true
}
fn skill_record(row: sqlx::postgres::PgRow) -> Value {
    let mut parent = value(&row, "parent");
    let version = value(&row, "version");
    merge(
        &mut parent,
        &version,
        &[
            "name",
            "description",
            "instructions",
            "license",
            "compatibility",
            "source",
            "references",
            "scripts",
            "assets",
            "files",
            "metadata",
            "tree",
        ],
    );
    copy_nullable(&mut parent, &version, "license");
    set_resolved_version_id(&mut parent, &version);
    strip(&mut parent, &["createdAtZ", "updatedAtZ"]);
    strip_nulls(
        &mut parent,
        &[
            "compatibility",
            "source",
            "references",
            "scripts",
            "assets",
            "files",
            "metadata",
        ],
    );
    parent
}
fn skill_write_response(mut skill: Value) -> Value {
    strip(&mut skill, &["resolvedVersionId", "tree"]);
    strip_nulls(&mut skill, &["activeVersionId", "authorId", "license"]);
    skill
}

async fn create_skill_version<'e>(
    pool: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let row=sqlx::query("INSERT INTO scarlett_skill_versions (id,\"skillId\",\"versionNumber\",name,description,instructions,license,compatibility,source,\"references\",scripts,assets,files,metadata,tree,\"changedFields\",\"changeMessage\",\"createdAt\") VALUES (gen_random_uuid()::text,$1,COALESCE((SELECT MAX(\"versionNumber\")+1 FROM scarlett_skill_versions WHERE \"skillId\"=$1),1),COALESCE($2::jsonb->>'name',''),COALESCE($2::jsonb->>'description',''),COALESCE($2::jsonb->>'instructions',''),$2::jsonb->>'license',$2::jsonb->'compatibility',$2::jsonb->'source',$2::jsonb->'references',$2::jsonb->'scripts',$2::jsonb->'assets',$2::jsonb->'files',$2::jsonb->'metadata',$2::jsonb->'tree',$3,$4,now()) RETURNING to_jsonb(scarlett_skill_versions.*) AS record").bind(id).bind(config).bind(changed).bind(message).fetch_one(pool).await?;
    Ok(response_version(
        value(&row, "record"),
        &[
            "license",
            "compatibility",
            "source",
            "references",
            "scripts",
            "assets",
            "files",
            "metadata",
            "tree",
            "changedFields",
            "changeMessage",
        ],
    ))
}

async fn collection_skill(pool: &PgPool, uri: &axum::http::Uri, headers: &HeaderMap) -> Response {
    let status = query(uri, "status");
    let author = query(uri, "authorId").filter(|author| !author.is_empty());
    let caller = crate::units::factory_request_auth::LOCAL_USER_ID;
    let visibility = query(uri, "visibility");
    let favorited = query(uri, "favoritedOnly").as_deref() == Some("true");
    let subject = query(uri, "pinFavoritedFor");
    let metadata =
        query(uri, "metadata").and_then(|input| serde_json::from_str::<Value>(&input).ok());
    let (page, per_page) = pagination(uri);
    let selection = r#"FROM scarlett_skills s
        JOIN LATERAL (SELECT x.* FROM scarlett_skill_versions x WHERE x."skillId"=s.id
        ORDER BY (x.id=s."activeVersionId" AND $1::text IS DISTINCT FROM 'draft') DESC NULLS LAST, x."versionNumber" DESC LIMIT 1) v ON TRUE
        LEFT JOIN scarlett_favorites f ON f."entityId"=s.id AND f."userId"=$2 AND f."entityType"='skill'
        WHERE ($1::text IS NULL OR s.status=$1)
          AND (s."authorId" IS NULL OR s."authorId"=$3 OR s.visibility='public')
          AND ($4::text IS NULL OR s."authorId"=$4)
          AND ($5::text IS NULL OR s.visibility=$5 OR ($5='public' AND s."authorId" IS NULL))
          AND ($6::jsonb IS NULL OR v.metadata @> $6)
          AND (NOT $7::boolean OR f."entityId" IS NOT NULL)"#;
    let sql = format!(
        r#"SELECT to_jsonb(s) || jsonb_build_object('isFavorited',f."entityId" IS NOT NULL) AS parent,
        to_jsonb(v) AS version {selection} ORDER BY (f."entityId" IS NOT NULL) DESC, s."createdAt" DESC, s.id OFFSET $8 LIMIT $9"#
    );
    let count = format!("SELECT COUNT(*) {selection}");
    let bind = |sql| {
        sqlx::query(sql)
            .bind(status.as_deref())
            .bind(subject.as_deref().unwrap_or(caller))
            .bind(caller)
            .bind(author.as_deref())
            .bind(visibility.as_deref())
            .bind(metadata.as_ref())
            .bind(favorited)
    };
    let rows = match bind(&sql)
        .bind(page.saturating_mul(per_page))
        .bind(per_page)
        .fetch_all(pool)
        .await
    {
        Ok(rows) => rows,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let total: i64 = match bind(&count).fetch_one(pool).await {
        Ok(row) => row.get(0),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let skills = rows.into_iter().map(skill_record).collect::<Vec<_>>();
    native_json(
        StatusCode::OK,
        json!({"skills":skills,"total":total,"page":page,"perPage":per_page,"hasMore":page.saturating_add(1).saturating_mul(per_page)<total}),
        headers,
    )
}

async fn create_skill(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let config = match read_body(request, headers).await {
        Ok(v)
            if valid_skill_fields(
                &v,
                &["name", "description", "instructions"],
                &[
                    "id",
                    "authorId",
                    "visibility",
                    "name",
                    "description",
                    "instructions",
                    "license",
                    "compatibility",
                    "source",
                    "references",
                    "scripts",
                    "assets",
                    "files",
                    "metadata",
                ],
                false,
            ) =>
        {
            v
        }
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let Some(name) = config.get("name").and_then(Value::as_str) else {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    for field in ["description", "instructions"] {
        if !config.get(field).is_some_and(Value::is_string) {
            return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
        }
    }
    let id = config
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| slug(name));
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive skill ID from name",
            headers,
        );
    }
    let visibility = match config.get("visibility").and_then(Value::as_str) {
        Some("public") => "public",
        Some("private") | None => "private",
        _ => return err(StatusCode::BAD_REQUEST, "Invalid request body", headers),
    };
    match insert_skill(pool, &id, visibility, &config).await {
        Ok(true) => {}
        Ok(false) => {
            return err(
                StatusCode::CONFLICT,
                format!("Skill with id {id} already exists"),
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
    }
    match resolved_skill(pool, &id).await {
        Ok(Some(v)) => native_json(StatusCode::OK, skill_write_response(v), headers),
        _ => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        ),
    }
}

async fn insert_skill(
    pool: &PgPool,
    id: &str,
    visibility: &str,
    config: &Value,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        r#"INSERT INTO scarlett_skills (id,status,"authorId",visibility,"favoriteCount","createdAt","updatedAt")
        VALUES ($1,'draft',$2,$3,0,now(),now()) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(id)
    .bind(crate::units::factory_request_auth::LOCAL_USER_ID)
    .bind(visibility)
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(false);
    }
    create_skill_version(
        &mut *tx,
        id,
        config,
        json!([
            "name",
            "description",
            "instructions",
            "license",
            "compatibility",
            "source",
            "references",
            "scripts",
            "assets",
            "files",
            "metadata",
            "tree"
        ]),
        Some("Initial version"),
    )
    .await?;
    tx.commit().await?;
    Ok(true)
}

async fn update_skill(pool: &PgPool, id: &str, request: Request, headers: &HeaderMap) -> Response {
    let changes = match read_body(request, headers).await {
        Ok(value)
            if valid_skill_fields(
                &value,
                &[],
                &[
                    "authorId",
                    "visibility",
                    "name",
                    "description",
                    "instructions",
                    "license",
                    "compatibility",
                    "source",
                    "references",
                    "scripts",
                    "assets",
                    "files",
                    "metadata",
                ],
                true,
            ) =>
        {
            value
        }
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let caller = crate::units::factory_request_auth::LOCAL_USER_ID;
    let target_owner = match changes.get("authorId") {
        Some(Value::Null) => None,
        Some(Value::String(owner)) if owner == caller => Some(caller),
        Some(_) => return err(StatusCode::BAD_REQUEST, "Invalid request body", headers),
        None => None,
    };
    let visibility = match changes.get("visibility").and_then(Value::as_str) {
        Some("private") => Some("private"),
        Some("public") => Some("public"),
        Some(_) => return err(StatusCode::BAD_REQUEST, "Invalid request body", headers),
        None if changes.get("visibility").is_some() => {
            return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
        }
        None => None,
    };
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let owned = match sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM scarlett_skills WHERE id=$1 AND ("authorId"=$2 OR "authorId" IS NULL) FOR UPDATE"#,
    )
    .bind(id)
    .bind(caller)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !owned {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    }
    let current = match resolved_skill(&mut *tx, id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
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
    let effective_owner = if changes.get("authorId").is_some() {
        target_owner
    } else {
        current.get("authorId").and_then(Value::as_str)
    };
    let effective_visibility = visibility
        .or_else(|| current.get("visibility").and_then(Value::as_str))
        .unwrap_or("public");
    if effective_owner.is_none() && effective_visibility != "public" {
        return err(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    }
    let fields = [
        "name",
        "description",
        "instructions",
        "license",
        "compatibility",
        "source",
        "references",
        "scripts",
        "assets",
        "files",
        "metadata",
    ];
    let mut config = obj();
    for field in fields {
        if let Some(value) = current.get(field) {
            config[field] = value.clone();
        }
    }
    if let Some(patch) = changes.get("metadata").and_then(Value::as_object) {
        let mut merged = current
            .get("metadata")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        merged.extend(patch.clone());
        config["metadata"] = Value::Object(merged);
    }
    for field in fields {
        if field != "metadata"
            && let Some(value) = changes.get(field)
        {
            config[field] = value.clone();
        }
    }
    let changed = fields
        .iter()
        .filter(|field| {
            changes.get(**field).is_some() && current.get(**field) != config.get(**field)
        })
        .copied()
        .collect::<Vec<_>>();
    let mut new_version_id = None;
    if !changed.is_empty() {
        let message = format!("Updated {}", changed.join(", "));
        let version = match create_skill_version(
            &mut *tx,
            id,
            &config,
            serde_json::to_value(&changed).unwrap_or_else(|_| json!([])),
            Some(&message),
        )
        .await
        {
            Ok(version) => version,
            Err(_) => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal Server Error",
                    headers,
                );
            }
        };
        new_version_id = version.get("id").and_then(Value::as_str).map(str::to_owned);
    }
    let parent_changed = current.get("authorId").and_then(Value::as_str) != effective_owner
        || current.get("visibility").and_then(Value::as_str) != Some(effective_visibility);
    if !changed.is_empty() || parent_changed {
        let version_result = sqlx::query("UPDATE scarlett_skills SET \"authorId\"=$2,visibility=$3,\"activeVersionId\"=COALESCE($4,\"activeVersionId\"),\"updatedAt\"=now() WHERE id=$1")
            .bind(id)
            .bind(effective_owner)
            .bind(effective_visibility)
            .bind(new_version_id)
            .execute(&mut *tx)
            .await;
        if version_result.is_err() {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let updated = match resolved_skill(&mut *tx, id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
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
    if tx.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(StatusCode::OK, skill_write_response(updated), headers)
}

async fn delete_skill(pool: &PgPool, id: &str, headers: &HeaderMap) -> Response {
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let owned = match sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM scarlett_skills WHERE id=$1 AND ("authorId"=$2 OR "authorId" IS NULL) FOR UPDATE"#,
    )
    .bind(id)
    .bind(crate::units::factory_request_auth::LOCAL_USER_ID)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(owner) => owner.is_some(),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !owned {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    }
    for statement in [
        r#"DELETE FROM scarlett_favorites WHERE "entityType"='skill' AND "entityId"=$1"#,
        r#"DELETE FROM scarlett_skill_versions WHERE "skillId"=$1"#,
    ] {
        if sqlx::query(statement)
            .bind(id)
            .execute(&mut *tx)
            .await
            .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let deleted = match sqlx::query(
        r#"DELETE FROM scarlett_skills WHERE id=$1 AND ("authorId"=$2 OR "authorId" IS NULL)"#,
    )
    .bind(id)
    .bind(crate::units::factory_request_auth::LOCAL_USER_ID)
    .execute(&mut *tx)
    .await
    {
        Ok(result) => result.rows_affected() == 1,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !deleted {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    }
    if tx.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(
        StatusCode::OK,
        json!({"success":true,"message":format!("Skill {id} deleted successfully")}),
        headers,
    )
}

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
    let ext = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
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

fn add_skill_file_node(nodes: &mut Vec<Value>, segments: &[&str], content: &str) {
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

fn unquote_frontmatter(value: &str) -> String {
    let value = value.trim();
    if value.len() > 1
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

fn parse_skill_frontmatter(content: &str) -> (serde_json::Map<String, Value>, String) {
    let mut metadata = serde_json::Map::new();
    let Some(rest) = content.strip_prefix("---") else {
        return (metadata, content.trim().to_string());
    };
    let Some((frontmatter, instructions)) = rest.split_once("\n---") else {
        return (metadata, content.trim().to_string());
    };
    for line in frontmatter.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let parsed = serde_json::from_str::<Value>(value)
            .unwrap_or_else(|_| Value::String(unquote_frontmatter(value)));
        metadata.insert(key.to_string(), parsed);
    }
    (metadata, instructions.trim().to_string())
}

fn subdirectory_paths(paths: &[String], directory: &str) -> Vec<String> {
    let prefix = format!("{directory}/");
    paths
        .iter()
        .filter_map(|path| path.strip_prefix(&prefix).map(str::to_owned))
        .collect()
}

async fn publish_skill(pool: &PgPool, id: &str, request: Request, headers: &HeaderMap) -> Response {
    let input = match read_body(request, headers).await {
        Ok(value) if valid_skill_fields(&value, &["skillPath"], &["skillPath"], false) => value,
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
                    "skillPath does not exist on the server filesystem: {}",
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
    let (frontmatter, instructions) = parse_skill_frontmatter(&skill_md);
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
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    let owned = match sqlx::query_scalar::<_, String>(
        r#"SELECT id FROM scarlett_skills WHERE id=$1 AND ("authorId"=$2 OR "authorId" IS NULL) FOR UPDATE"#,
    )
    .bind(id)
    .bind(crate::units::factory_request_auth::LOCAL_USER_ID)
    .fetch_optional(&mut *tx)
    .await
    {
        Ok(owner) => owner.is_some(),
        Err(_) => {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    };
    if !owned {
        return err(
            StatusCode::NOT_FOUND,
            format!("Stored skill with id {id} not found"),
            headers,
        );
    }
    let current = match resolved_skill(&mut *tx, id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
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
    let tree = json!({"entries":tree_entries});
    let mut config = obj();
    for key in [
        "name",
        "description",
        "instructions",
        "license",
        "compatibility",
        "source",
        "references",
        "scripts",
        "assets",
        "files",
        "metadata",
        "tree",
    ] {
        if let Some(value) = current.get(key) {
            config[key] = value.clone();
        }
    }
    for (key, value) in snapshot {
        config[key] = value;
    }
    config["tree"] = tree;
    config["files"] = json!(file_nodes);
    for (hash, (content, size, mime)) in blobs {
        if sqlx::query("INSERT INTO scarlett_skill_blobs(hash,content,size,\"mimeType\",\"createdAt\") VALUES($1,$2,$3,$4,now()) ON CONFLICT(hash) DO NOTHING").bind(hash).bind(content).bind(size as i64).bind(mime).execute(&mut *tx).await.is_err(){return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)}
    }
    let field_order = [
        "name",
        "description",
        "instructions",
        "license",
        "compatibility",
        "source",
        "references",
        "scripts",
        "assets",
        "files",
        "metadata",
        "tree",
    ];
    let changed = field_order
        .iter()
        .filter(|field| config.get(**field) != current.get(**field))
        .copied()
        .collect::<Vec<_>>();
    if !changed.is_empty() {
        let msg = format!("Updated {}", changed.join(", "));
        if create_skill_version(&mut *tx, id, &config, json!(changed), Some(&msg))
            .await
            .is_err()
        {
            return err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            );
        }
    }
    let latest=match sqlx::query_scalar::<_,String>("SELECT id FROM scarlett_skill_versions WHERE \"skillId\"=$1 ORDER BY \"versionNumber\" DESC LIMIT 1").bind(id).fetch_optional(&mut *tx).await{Ok(v)=>v,Err(_)=>return err(StatusCode::INTERNAL_SERVER_ERROR,"Internal Server Error",headers)};
    match sqlx::query("UPDATE scarlett_skills SET status='published',\"activeVersionId\"=COALESCE($2,\"activeVersionId\"),\"updatedAt\"=now() WHERE id=$1").bind(id).bind(latest).execute(&mut *tx).await {
        Ok(result) if result.rows_affected() == 1 => {},
        Ok(_) => return err(StatusCode::NOT_FOUND, format!("Stored skill with id {id} not found"), headers),
        Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", headers),
    }
    let published = match resolved_skill(&mut *tx, id).await {
        Ok(Some(value)) => value,
        Ok(None) => {
            return err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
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
    if tx.commit().await.is_err() {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Internal Server Error",
            headers,
        );
    }
    native_json(StatusCode::OK, published, headers)
}

pub(super) async fn skills(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/skills").unwrap_or("");
    if tail.is_empty() {
        return match method {
            Method::GET => collection_skill(pool, request.uri(), headers).await,
            Method::POST => create_skill(pool, request, headers).await,
            _ => err(
                StatusCode::METHOD_NOT_ALLOWED,
                "Method Not Allowed",
                headers,
            ),
        };
    }
    let parts = tail.trim_start_matches('/').split('/').collect::<Vec<_>>();
    let id = parts[0];
    if matches!(method, Method::PATCH | Method::DELETE | Method::POST)
        && parts.get(1) != Some(&"favorite")
    {
        match sqlx::query_scalar::<_,bool>(r#"SELECT EXISTS(SELECT 1 FROM scarlett_skills WHERE id=$1 AND ("authorId"=$2 OR "authorId" IS NULL))"#).bind(id).bind(crate::units::factory_request_auth::LOCAL_USER_ID).fetch_one(pool).await {
            Ok(true) => {},
            Ok(false) => return err(StatusCode::NOT_FOUND, format!("Stored skill with id {id} not found"), headers),
            Err(_) => return err(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error", headers),
        }
    }
    if parts.len() == 2 && parts[1] == "publish" && method == Method::POST {
        return publish_skill(pool, id, request, headers).await;
    }
    if parts.len() == 2
        && parts[1] == "favorite"
        && (method == Method::PUT || method == Method::DELETE)
    {
        let caller_id = crate::units::factory_request_auth::LOCAL_USER_ID;
        return match toggle_favorite(pool, caller_id, "skill", id, method == Method::PUT).await {
            Ok(result) => native_json(StatusCode::OK, result, headers),
            Err(sqlx::Error::RowNotFound) => err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        };
    }
    if parts.len() != 1 || id.is_empty() {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    match method {
        Method::GET => match resolved_skill(pool, id).await {
            Ok(Some(v)) => native_json(StatusCode::OK, v, headers),
            Ok(None) => err(
                StatusCode::NOT_FOUND,
                format!("Stored skill with id {id} not found"),
                headers,
            ),
            Err(_) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal Server Error",
                headers,
            ),
        },
        Method::PATCH => update_skill(pool, id, request, headers).await,
        Method::DELETE => delete_skill(pool, id, headers).await,
        _ => err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        ),
    }
}
