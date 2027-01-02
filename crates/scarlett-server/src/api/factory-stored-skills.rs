use super::*;
use crate::units::factory_scarlett_api_stored_agents::{hono_param, storage_failure};
use crate::units::parity::mastra::stored_query::{Order, Page, QueryReader};
use crate::units::parity::mastra::stored_scope::AuthorFilter;
use sqlx::{Postgres, QueryBuilder};

#[path = "factory-stored-skills-publish.rs"]
mod publish;

#[path = "factory-editor-skill-import.rs"]
mod registry_import;
pub(in crate::units) use registry_import::{import_registry_skill, import_skills_sh};

const SKILL_FIELDS: [&str; 11] = [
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

async fn resolved_skill<'e>(
    executor: impl sqlx::Executor<'e, Database = Postgres>,
    scope: &StoredScope,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT to_jsonb(s) || jsonb_build_object('isFavorited',EXISTS(
               SELECT 1 FROM scarlett_favorites f WHERE f.org_id=s.org_id AND f.project_id=s.project_id
               AND f."userId"=$4 AND f."entityType"='skill' AND f."entityId"=s.id)) AS parent,
               to_jsonb(v) AS version
           FROM scarlett_skills s LEFT JOIN LATERAL (
               SELECT x.* FROM scarlett_skill_versions x
               WHERE x.org_id=s.org_id AND x.project_id=s.project_id AND x."skillId"=s.id
               ORDER BY (x.id=s."activeVersionId") IS TRUE DESC,x."versionNumber" DESC LIMIT 1) v ON TRUE
           WHERE s.id=$1 AND s.org_id=$2 AND s.project_id=$3::uuid"#,
    )
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .bind(scope.user_id())
    .fetch_optional(executor)
    .await?;
    Ok(row.map(skill_record))
}

fn may(scope: &StoredScope, action: StoredAction, id: &str, skill: &Value) -> bool {
    scope.allows(
        StoredResource::Skills,
        action,
        id,
        skill["authorId"].as_str(),
        skill["visibility"] == "public",
    )
}

async fn writable_skill(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    scope: &StoredScope,
    id: &str,
    action: StoredAction,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    sqlx::query(
        "SELECT 1 FROM scarlett_skills WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid FOR UPDATE",
    )
    .bind(id)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(&mut **tx)
    .await
    .map_err(|error| storage_failure(&error, headers))?;
    match resolved_skill(&mut **tx, scope, id).await {
        Ok(Some(skill)) if may(scope, action, id, &skill) => Ok(skill),
        Ok(Some(_)) => Err(denied(headers)),
        Ok(None) => Err(missing(id, headers)),
        Err(error) => Err(storage_failure(&error, headers)),
    }
}

fn denied(headers: &HeaderMap) -> Response {
    err(StatusCode::NOT_FOUND, "Not found", headers)
}

fn missing(id: &str, headers: &HeaderMap) -> Response {
    err(
        StatusCode::NOT_FOUND,
        format!("Stored skill with id {id} not found"),
        headers,
    )
}

fn valid_skill_source(value: &Value) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let paths: &[&str] = match object.get("type").and_then(Value::as_str) {
        Some("external") => &["packagePath"],
        Some("local") => &["projectPath"],
        Some("managed") => &["mastraPath", "legacyPath"],
        _ => return false,
    };
    object.len() == 2
        && paths
            .iter()
            .any(|path| object.get(*path).is_some_and(Value::is_string))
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
    if object
        .keys()
        .any(|key| !allowed.contains(&key.as_str()) && !SKILL_FIELDS.contains(&key.as_str()))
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
    strip(
        &mut parent,
        &["createdAtZ", "updatedAtZ", "org_id", "project_id"],
    );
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
    scope: &StoredScope,
    id: &str,
    config: &Value,
    changed: Value,
    message: Option<&str>,
) -> Result<Value, sqlx::Error> {
    let row=sqlx::query("INSERT INTO scarlett_skill_versions (id,\"skillId\",org_id,project_id,\"versionNumber\",name,description,instructions,license,compatibility,source,\"references\",scripts,assets,files,metadata,tree,\"changedFields\",\"changeMessage\",\"createdAt\") VALUES (gen_random_uuid()::text,$1,$5,$6::uuid,COALESCE((SELECT MAX(\"versionNumber\")+1 FROM scarlett_skill_versions WHERE \"skillId\"=$1 AND org_id=$5 AND project_id=$6::uuid),1),COALESCE($2::jsonb->>'name',''),COALESCE($2::jsonb->>'description',''),COALESCE($2::jsonb->>'instructions',''),$2::jsonb->>'license',$2::jsonb->'compatibility',$2::jsonb->'source',$2::jsonb->'references',$2::jsonb->'scripts',$2::jsonb->'assets',$2::jsonb->'files',$2::jsonb->'metadata',$2::jsonb->'tree',$3,$4,now()) RETURNING to_jsonb(scarlett_skill_versions.*) AS record").bind(id).bind(config).bind(changed).bind(message).bind(scope.org_id()).bind(scope.project_key()).fetch_one(pool).await?;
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

struct Listing {
    status: Option<&'static str>,
    page: Page,
    order: Order,
    filter: AuthorFilter,
    metadata: Option<Value>,
    favorited_only: bool,
    favorite_subject: Option<String>,
}

impl Listing {
    fn parse(
        query: Option<&str>,
        scope: &StoredScope,
        headers: &HeaderMap,
    ) -> Result<Self, Box<Response>> {
        let mut reader = QueryReader::new(query);
        let author = reader.text("authorId").filter(|author| !author.is_empty());
        let public_only = reader.public_only();
        let listing = Self {
            status: reader.status(),
            page: reader.page(100),
            order: reader.order(&["createdAt", "updatedAt"], "createdAt", false),
            filter: scope.author_filter(StoredResource::Skills, author.as_deref(), public_only),
            metadata: reader.metadata(),
            favorited_only: reader.flag("favoritedOnly"),
            favorite_subject: reader.text("pinFavoritedFor"),
        };
        reader.finish(headers)?;
        Ok(listing)
    }
}

fn push_favorite(sql: &mut QueryBuilder<'_, Postgres>, user_id: &str) {
    sql.push(
        "EXISTS(SELECT 1 FROM scarlett_favorites f WHERE f.org_id=a.org_id AND f.project_id=a.project_id \
         AND f.\"entityType\"='skill' AND f.\"entityId\"=a.id AND f.\"userId\"=",
    )
    .push_bind(user_id.to_owned())
    .push(")");
}

async fn fetch_skills(
    pool: &PgPool,
    scope: &StoredScope,
    listing: &Listing,
) -> Result<(Vec<Value>, i64), sqlx::Error> {
    let mut sql = QueryBuilder::<Postgres>::new("WITH eligible AS (SELECT a.*,");
    push_favorite(&mut sql, scope.user_id());
    sql.push(
        " AS is_favorited,to_jsonb(v) AS version FROM scarlett_skills a JOIN LATERAL (\
         SELECT x.* FROM scarlett_skill_versions x WHERE x.org_id=a.org_id AND x.project_id=a.project_id \
         AND x.\"skillId\"=a.id ORDER BY (",
    )
    .push_bind(listing.status != Some("draft"))
    .push(
        " AND x.id=a.\"activeVersionId\") IS TRUE DESC,x.\"versionNumber\" DESC LIMIT 1) v ON TRUE WHERE ",
    );
    scope.push(&mut sql, "a");
    if let Some(status) = listing.status {
        sql.push(" AND a.status=").push_bind(status);
    }
    listing.filter.push(&mut sql, StoredResource::Skills);
    if let Some(metadata) = &listing.metadata {
        sql.push(" AND v.metadata @> ").push_bind(metadata);
    }
    if listing.favorited_only {
        sql.push(" AND ");
        push_favorite(
            &mut sql,
            listing
                .favorite_subject
                .as_deref()
                .unwrap_or(scope.user_id()),
        );
    }
    let Order { field, direction } = listing.order;
    sql.push(format!(
        "), total AS (SELECT COUNT(*) AS total FROM eligible), \
         page AS (SELECT * FROM eligible ORDER BY \"{field}\" {direction},id ASC LIMIT "
    ))
    .push_bind(listing.page.per_page)
    .push(" OFFSET ")
    .push_bind(listing.page.offset())
    .push(format!(
        ") SELECT CASE WHEN page.id IS NOT NULL THEN to_jsonb(page)-'is_favorited'-'version' END AS parent,\
         page.version,page.is_favorited,total.total FROM total LEFT JOIN page ON TRUE \
         ORDER BY page.\"{field}\" {direction} NULLS LAST,page.id ASC NULLS LAST"
    ));
    let rows = sql.build().fetch_all(pool).await?;
    let total = rows
        .first()
        .map(|row| row.try_get("total"))
        .transpose()?
        .unwrap_or_default();
    let mut skills = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(favorited) = row.try_get::<Option<bool>, _>("is_favorited")? else {
            continue;
        };
        let mut skill = skill_record(row);
        skill["isFavorited"] = Value::Bool(listing.favorited_only || favorited);
        skills.push(skill);
    }
    Ok((skills, total))
}

async fn collection_skill(
    pool: &PgPool,
    scope: &StoredScope,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let listing = match Listing::parse(query, scope, headers) {
        Ok(listing) => listing,
        Err(refused) => return *refused,
    };
    match fetch_skills(pool, scope, &listing).await {
        Ok((skills, total)) => native_json(
            StatusCode::OK,
            json!({
                "skills":skills,
                "total":total,
                "page":listing.page.page,
                "perPage":listing.page.per_page,
                "hasMore":listing.page.has_more(total)
            }),
            headers,
        ),
        Err(error) => storage_failure(&error, headers),
    }
}

fn collect_file_paths(nodes: &[Value], prefix: &str, paths: &mut Vec<String>, explicit: usize) {
    for node in nodes {
        let path = format!("{prefix}/{}", node["name"].as_str().unwrap_or_default());
        if node["type"] == "file" {
            if !paths[..explicit].contains(&path) {
                paths.push(path);
            }
        } else if let Some(children) = node["children"].as_array() {
            collect_file_paths(children, &path, paths, explicit);
        }
    }
}

fn index_files(config: &mut Value) {
    let Some(files) = config["files"].as_array().cloned() else {
        return;
    };
    let folder = |nodes: &[Value], name: Option<&str>| {
        nodes
            .iter()
            .find(|node| node["type"] == "folder" && name.is_none_or(|name| node["name"] == name))
            .and_then(|node| node["children"].as_array().cloned())
    };
    let Some(root) = folder(&files, None) else {
        return;
    };
    for name in ["references", "scripts", "assets"] {
        let Some(children) = folder(&root, Some(name)).filter(|nodes| !nodes.is_empty()) else {
            continue;
        };
        let mut paths: Vec<String> = Vec::new();
        for path in config[name].as_array().into_iter().flatten() {
            if let Some(path) = path.as_str()
                && !paths.iter().any(|known| known == path)
            {
                paths.push(path.to_owned());
            }
        }
        let explicit = paths.len();
        collect_file_paths(&children, name, &mut paths, explicit);
        if !paths.is_empty() {
            config[name] = json!(paths);
        }
    }
}

async fn create_skill(
    pool: &PgPool,
    scope: &StoredScope,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let mut config = match read_body(request, headers).await {
        Ok(config)
            if valid_skill_fields(
                &config,
                &["name", "description", "instructions"],
                &["id", "authorId", "visibility"],
                false,
            ) =>
        {
            config
        }
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    let id = match config["id"].as_str().filter(|id| !id.is_empty()) {
        Some(id) => id.to_owned(),
        None => slug(config["name"].as_str().unwrap_or_default()),
    };
    if id.is_empty() {
        return err(
            StatusCode::BAD_REQUEST,
            "Could not derive skill ID from name. Please provide an explicit id.",
            headers,
        );
    }
    if id.contains('\0') {
        return invalid_body(headers);
    }
    index_files(&mut config);
    let visibility = config["visibility"].as_str().unwrap_or("private");
    match insert_skill(pool, scope, &id, visibility, &config).await {
        Ok(true) => {}
        Ok(false) => {
            return err(
                StatusCode::CONFLICT,
                format!("Skill with id {id} already exists"),
                headers,
            );
        }
        Err(error) => return storage_failure(&error, headers),
    }
    match resolved_skill(pool, scope, &id).await {
        Ok(Some(skill)) => native_json(StatusCode::OK, skill_write_response(skill), headers),
        Ok(None) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to resolve created skill",
            headers,
        ),
        Err(error) => storage_failure(&error, headers),
    }
}

async fn insert_skill(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    visibility: &str,
    config: &Value,
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    let inserted = sqlx::query(
        r#"INSERT INTO scarlett_skills (id,status,"authorId",visibility,"favoriteCount","createdAt","updatedAt",org_id,project_id)
        VALUES ($1,'draft',$2,$3,0,now(),now(),$4,$5::uuid) ON CONFLICT DO NOTHING"#,
    ).bind(id)
    .bind(config["authorId"].as_str().unwrap_or(scope.user_id()))
    .bind(visibility)
    .bind(scope.org_id())
    .bind(scope.project_key())
    .execute(&mut *tx)
    .await?;
    if inserted.rows_affected() == 0 {
        return Ok(false);
    }
    create_skill_version(
        &mut *tx,
        scope,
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

async fn update_skill(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    request: Request,
    headers: &HeaderMap,
) -> Response {
    let mut changes = match read_body(request, headers).await {
        Ok(changes) if valid_skill_fields(&changes, &[], &["authorId", "visibility"], true) => {
            changes
        }
        Ok(_) => return invalid_body(headers),
        Err(response) => return response,
    };
    index_files(&mut changes);
    match write_update(pool, scope, id, &changes, headers).await {
        Ok(skill) => native_json(StatusCode::OK, skill_write_response(skill), headers),
        Err(refused) => refused,
    }
}

async fn write_update(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    changes: &Value,
    headers: &HeaderMap,
) -> Result<Value, Response> {
    let failed = |error: sqlx::Error| storage_failure(&error, headers);
    let mut tx = pool.begin().await.map_err(failed)?;
    let current = writable_skill(&mut tx, scope, id, StoredAction::Edit, headers).await?;
    let owner = changes
        .get("authorId")
        .and_then(Value::as_str)
        .or_else(|| current["authorId"].as_str());
    let visibility = changes["visibility"]
        .as_str()
        .or_else(|| current["visibility"].as_str())
        .unwrap_or("public");
    if owner.is_none() {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "Invalid request body",
            headers,
        ));
    }
    let mut config = obj();
    let mut changed = Vec::new();
    for field in SKILL_FIELDS {
        let before = current.get(field);
        let mut after = before.cloned();
        if let Some(change) = changes.get(field) {
            after = Some(match (field, change.as_object()) {
                ("metadata", Some(patch)) => {
                    let mut merged = current[field].as_object().cloned().unwrap_or_default();
                    merged.extend(patch.clone());
                    Value::Object(merged)
                }
                _ => change.clone(),
            });
            if after.as_ref() != before {
                changed.push(field);
            }
        }
        if let Some(after) = after {
            config[field] = after;
        }
    }
    let version = if changed.is_empty() {
        None
    } else {
        let message = format!("Updated {}", changed.join(", "));
        Some(
            create_skill_version(&mut *tx, scope, id, &config, json!(changed), Some(&message))
                .await
                .map_err(failed)?,
        )
    };
    if version.is_some()
        || current["authorId"].as_str() != owner
        || current["visibility"].as_str() != Some(visibility)
    {
        sqlx::query(
            r#"UPDATE scarlett_skills SET "authorId"=$4,visibility=$5,
               "activeVersionId"=COALESCE($6,"activeVersionId"),"updatedAt"=now()
               WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        )
        .bind(id)
        .bind(scope.org_id())
        .bind(scope.project_key())
        .bind(owner)
        .bind(visibility)
        .bind(version.as_ref().and_then(|version| version["id"].as_str()))
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
    }
    let updated = resolved_skill(&mut *tx, scope, id)
        .await
        .map_err(failed)?
        .ok_or_else(|| missing(id, headers))?;
    tx.commit().await.map_err(failed)?;
    Ok(updated)
}

async fn delete_skill(
    pool: &PgPool,
    scope: &StoredScope,
    id: &str,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let failed = |error: sqlx::Error| storage_failure(&error, headers);
    let mut tx = pool.begin().await.map_err(failed)?;
    writable_skill(&mut tx, scope, id, StoredAction::Delete, headers).await?;
    for statement in [
        r#"DELETE FROM scarlett_favorites WHERE "entityType"='skill' AND "entityId"=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        r#"DELETE FROM scarlett_skill_versions WHERE "skillId"=$1 AND org_id=$2 AND project_id=$3::uuid"#,
        "DELETE FROM scarlett_skills WHERE id=$1 AND org_id=$2 AND project_id=$3::uuid",
    ] {
        sqlx::query(statement)
            .bind(id)
            .bind(scope.org_id())
            .bind(scope.project_key())
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
    }
    tx.commit().await.map_err(failed)
}

pub(super) async fn skills(pool: &PgPool, request: Request, headers: &HeaderMap) -> Response {
    let scope = match StoredScope::require(request.extensions(), headers) {
        Ok(scope) => scope,
        Err(refused) => return *refused,
    };
    let path = request.uri().path().to_owned();
    let method = request.method().clone();
    let tail = path.strip_prefix("/api/stored/skills").unwrap_or("");
    let (id, operation) = match tail.strip_prefix('/') {
        None => ("", None),
        Some(rest) => match rest.split_once('/') {
            None => (rest, None),
            Some((id, operation)) => (id, Some(operation)),
        },
    };
    let action = match method {
        Method::GET => "read",
        Method::DELETE => "delete",
        Method::POST if operation == Some("publish") => "publish",
        _ => "write",
    };
    if let Err(refused) = scope.permit(StoredResource::Skills, action, headers) {
        return *refused;
    }
    let not_allowed = || {
        err(
            StatusCode::METHOD_NOT_ALLOWED,
            "Method Not Allowed",
            headers,
        )
    };
    if tail.is_empty() {
        return match method {
            Method::GET => collection_skill(pool, &scope, request.uri().query(), headers).await,
            Method::POST => create_skill(pool, &scope, request, headers).await,
            _ => not_allowed(),
        };
    }
    if id.is_empty() {
        return err(StatusCode::NOT_FOUND, "Not Found", headers);
    }
    let id = hono_param(id);
    let id = id.as_str();
    if id.contains('\0') {
        return missing(id, headers);
    }
    match (operation, method) {
        (None, Method::GET) => match resolved_skill(pool, &scope, id).await {
            Ok(Some(skill)) if may(&scope, StoredAction::Read, id, &skill) => {
                native_json(StatusCode::OK, skill, headers)
            }
            Ok(Some(_)) => denied(headers),
            Ok(None) => missing(id, headers),
            Err(error) => storage_failure(&error, headers),
        },
        (None, Method::PATCH) => update_skill(pool, &scope, id, request, headers).await,
        (None, Method::DELETE) => match delete_skill(pool, &scope, id, headers).await {
            Ok(()) => native_json(
                StatusCode::OK,
                json!({"success":true,"message":format!("Skill {id} deleted successfully")}),
                headers,
            ),
            Err(refused) => refused,
        },
        (Some("publish"), Method::POST) => {
            publish::publish_skill(pool, &scope, id, request, headers).await
        }
        (Some("favorite"), method @ (Method::PUT | Method::DELETE)) => {
            let favorited = method == Method::PUT;
            match toggle_favorite(pool, &scope, StoredResource::Skills, id, favorited).await {
                Ok(result) => native_json(StatusCode::OK, result, headers),
                Err(sqlx::Error::RowNotFound) => missing(id, headers),
                Err(error) => storage_failure(&error, headers),
            }
        }
        (None, _) => not_allowed(),
        _ => err(StatusCode::NOT_FOUND, "Not Found", headers),
    }
}
