use serde_json::{Map, Value};
use sqlx::{PgConnection, Row, postgres::PgRow, types::Json};

use super::super::factory_scarlett_api_responses::compose::SCOPE_KEY;
use super::super::factory_scarlett_api_stored_extra::normalize_date_time;
use super::kind::Kind;
use super::problem::Problem;
use super::scope::Scope;
use super::validate::{self, same};

const MAX_VERSIONS: i64 = 50;
pub(super) const SCOPED: &str = r#"p."organizationId"=$1 AND p."projectId"=$2 AND ($3::text IS NULL OR p.metadata -> $4::text = to_jsonb($3::text))"#;

type Query<'q> = sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>;

pub(super) fn conversation(kind: Kind, scope: &Scope) -> Option<&str> {
    (kind == Kind::Prompt).then_some(scope.conversation.as_str())
}

pub(super) fn scoped<'q>(sql: &'q str, kind: Kind, scope: &'q Scope) -> Query<'q> {
    sqlx::query(sql)
        .bind(&scope.organization)
        .bind(&scope.project)
        .bind(conversation(kind, scope))
        .bind(SCOPE_KEY)
}

fn present(mut value: Value) -> Value {
    normalize_date_time(&mut value, "createdAt", "createdAtZ");
    if value.get("updatedAt").is_some() {
        normalize_date_time(&mut value, "updatedAt", "updatedAtZ");
    }
    if let Some(object) = value.as_object_mut() {
        object.retain(|_, value| !value.is_null());
    }
    value
}

fn utc(row: &str, column: &str) -> String {
    format!(
        r#"'{column}Z',to_char(COALESCE({row}."{column}Z" AT TIME ZONE 'UTC',{row}."{column}"),'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')"#
    )
}

pub(super) struct Version {
    pub(super) id: String,
    pub(super) number: i32,
    pub(super) record: Value,
}

impl Version {
    pub(super) fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("version_id")?,
            number: row.try_get("version_number")?,
            record: present(row.try_get("version")?),
        })
    }

    pub(super) fn config(&self, fields: &[&str]) -> Map<String, Value> {
        fields
            .iter()
            .filter_map(|field| {
                self.record
                    .get(*field)
                    .map(|value| ((*field).to_owned(), value.clone()))
            })
            .collect()
    }
}

pub(super) fn version_columns() -> String {
    format!(
        r#"to_jsonb(v)||jsonb_build_object({}) AS version,v.id AS version_id,v."versionNumber" AS version_number"#,
        utc("v", "createdAt")
    )
}

pub(super) struct Parent {
    pub(super) active: Option<String>,
    pub(super) metadata: Option<Value>,
}

pub(super) async fn lock_parent(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
) -> Result<Option<Parent>, sqlx::Error> {
    let sql = format!(
        r#"SELECT p."activeVersionId" AS active,p.metadata FROM {} p WHERE {SCOPED} AND p.id=$5 FOR UPDATE"#,
        kind.table()
    );
    scoped(&sql, kind, scope)
        .bind(id)
        .fetch_optional(connection)
        .await?
        .map(|row| {
            Ok(Parent {
                active: row.try_get("active")?,
                metadata: row.try_get("metadata")?,
            })
        })
        .transpose()
}

pub(super) async fn parent_exists(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
) -> Result<bool, sqlx::Error> {
    let sql = format!(
        "SELECT 1 FROM {} p WHERE {SCOPED} AND p.id=$5",
        kind.table()
    );
    scoped(&sql, kind, scope)
        .bind(id)
        .fetch_optional(connection)
        .await
        .map(|row| row.is_some())
}

pub(super) async fn latest_version(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
) -> Result<Option<Version>, sqlx::Error> {
    let sql = format!(
        r#"SELECT {} FROM {} v JOIN {} p ON p.id=v."{}" WHERE {SCOPED} AND p.id=$5 ORDER BY v."versionNumber" DESC LIMIT 1"#,
        version_columns(),
        kind.versions(),
        kind.table(),
        kind.parent_column()
    );
    scoped(&sql, kind, scope)
        .bind(id)
        .fetch_optional(connection)
        .await?
        .map(|row| Version::from_row(&row))
        .transpose()
}

pub(super) async fn get_version(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
    version: &str,
) -> Result<Version, Problem> {
    let sql = format!(
        r#"SELECT {},v."{}" AS parent_id FROM {} v JOIN {} p ON p.id=v."{}" WHERE {SCOPED} AND v.id=$5"#,
        version_columns(),
        kind.parent_column(),
        kind.versions(),
        kind.table(),
        kind.parent_column()
    );
    let row = scoped(&sql, kind, scope)
        .bind(version)
        .fetch_optional(connection)
        .await?
        .ok_or_else(|| Problem::MissingVersion(version.to_owned()))?;
    if row.try_get::<&str, _>("parent_id")? != id {
        return Err(Problem::ForeignVersion(
            kind,
            version.to_owned(),
            id.to_owned(),
        ));
    }
    Ok(Version::from_row(&row)?)
}

#[derive(Clone, Copy)]
pub(super) enum Resolution {
    Draft,
    Published,
    PerRow,
}

impl Resolution {
    pub(super) fn for_list(status: Option<&str>) -> Self {
        match status {
            Some("draft") => Self::Draft,
            Some(_) => Self::Published,
            None => Self::PerRow,
        }
    }
}

pub(super) fn resolved_select(kind: Kind, resolution: Resolution) -> String {
    let versions = kind.versions();
    let parent = kind.parent_column();
    let published = format!(
        r#"COALESCE((SELECT a.id FROM {versions} a WHERE a.id=p."activeVersionId" AND a."{parent}"=p.id),latest.id)"#
    );
    let chosen = match resolution {
        Resolution::Draft => "latest.id".to_owned(),
        Resolution::Published => published,
        Resolution::PerRow => {
            format!("CASE WHEN p.status='draft' THEN latest.id ELSE {published} END")
        }
    };
    format!(
        r#"SELECT (to_jsonb(p)-'organizationId'-'projectId')||jsonb_build_object({},{}) AS parent,
                  to_jsonb(v) AS version,latest.id AS latest_id
           FROM {} p
           LEFT JOIN LATERAL (SELECT l.id FROM {versions} l WHERE l."{parent}"=p.id
                              ORDER BY l."versionNumber" DESC LIMIT 1) latest ON TRUE
           LEFT JOIN {versions} v ON v.id={chosen}"#,
        utc("p", "createdAt"),
        utc("p", "updatedAt"),
        kind.table()
    )
}

pub(super) fn resolved_row(kind: Kind, row: &PgRow) -> Result<Value, sqlx::Error> {
    let mut record = present(row.try_get("parent")?);
    let version: Option<Value> = row.try_get("version")?;
    let latest: Option<&str> = row.try_get("latest_id")?;
    if let Some(object) = record.as_object_mut() {
        let active = object.get("activeVersionId").and_then(Value::as_str);
        let has_draft = latest.is_some_and(|latest| Some(latest) != active);
        if let Some(Value::Object(mut version)) = version {
            for field in kind.fields() {
                if let Some(value) = version.remove(*field).filter(|value| !value.is_null()) {
                    object.insert((*field).to_owned(), value);
                }
            }
            if let Some(id) = version.remove("id") {
                object.insert("resolvedVersionId".to_owned(), id);
            }
        }
        if kind == Kind::Prompt {
            object.insert("hasDraft".to_owned(), Value::Bool(has_draft));
        }
    }
    Ok(record)
}

pub(super) async fn get_resolved(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
    draft: bool,
) -> Result<Value, Problem> {
    let sql = format!(
        "{} WHERE {SCOPED} AND p.id=$5",
        resolved_select(
            kind,
            if draft {
                Resolution::Draft
            } else {
                Resolution::Published
            },
        )
    );
    let row = scoped(&sql, kind, scope)
        .bind(id)
        .fetch_optional(connection)
        .await?
        .ok_or_else(|| Problem::MissingResource(kind, id.to_owned()))?;
    Ok(resolved_row(kind, &row)?)
}

pub(super) async fn insert_parent(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
    author: Option<&str>,
    metadata: Option<&Value>,
) -> Result<(), Problem> {
    let sql = format!(
        r#"INSERT INTO {} (id,status,"authorId",metadata,"organizationId","projectId","createdAt","updatedAt","createdAtZ","updatedAtZ")
           VALUES ($1,'draft',$2,$3,$4,$5,now(),now(),now(),now()) ON CONFLICT (id) DO NOTHING"#,
        kind.table()
    );
    let inserted = sqlx::query(&sql)
        .bind(id)
        .bind(author)
        .bind(metadata)
        .bind(&scope.organization)
        .bind(&scope.project)
        .execute(connection)
        .await?;
    if inserted.rows_affected() == 1 {
        Ok(())
    } else {
        Err(Problem::Duplicate(kind, id.to_owned()))
    }
}

pub(super) fn changed_fields(
    fields: &[&str],
    previous: Option<&Map<String, Value>>,
    current: &Map<String, Value>,
) -> Vec<String> {
    fields
        .iter()
        .filter(|field| match previous {
            Some(previous) => !same(previous.get(**field), current.get(**field)),
            None => current.contains_key(**field),
        })
        .map(|field| (*field).to_owned())
        .collect()
}

pub(super) struct NewVersion<'a> {
    pub(super) config: &'a Map<String, Value>,
    pub(super) changed: &'a [String],
    pub(super) message: Option<&'a str>,
}

pub(super) async fn append_version(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
    active: Option<&str>,
    new: &NewVersion<'_>,
) -> Result<Version, Problem> {
    // A snapshot without its required fields would otherwise insert SQL NULL into
    // NOT NULL columns and surface as a 500; report it as a body validation error.
    validate::snapshot(kind, new.config).map_err(Problem::Body)?;
    // Serialize version-number allocation on the parent row, so correctness does
    // not depend on every caller remembering to lock it first.
    lock_parent(connection, kind, scope, id)
        .await?
        .ok_or_else(|| Problem::MissingParent(kind, id.to_owned()))?;
    let versions = kind.versions();
    let parent = kind.parent_column();
    let mut columns = String::new();
    let mut values = String::new();
    for field in kind.fields() {
        let textual = matches!(
            *field,
            "name" | "description" | "content" | "type" | "instructions"
        );
        let arrow = if textual { "->>" } else { "->" };
        columns.push_str(&format!(r#""{field}","#));
        values.push_str(&format!("$2::jsonb {arrow} '{field}',"));
    }
    let sql = format!(
        r#"INSERT INTO {versions} AS v (id,"{parent}","versionNumber",{columns}"changedFields","changeMessage","createdAt","createdAtZ")
           SELECT gen_random_uuid()::text,$1,COALESCE((SELECT MAX("versionNumber") FROM {versions} WHERE "{parent}"=$1),0)+1,{values}$3,$4,now(),now()
           RETURNING {}"#,
        version_columns()
    );
    let row = sqlx::query(&sql)
        .bind(id)
        .bind(Json(new.config))
        .bind(Json(new.changed))
        .bind(new.message)
        .fetch_one(&mut *connection)
        .await?;
    let created = Version::from_row(&row)?;
    let sql = format!(
        r#"DELETE FROM {versions} WHERE id IN (
               SELECT id FROM {versions} WHERE "{parent}"=$1 AND id IS DISTINCT FROM $2
               ORDER BY "versionNumber"
               LIMIT GREATEST((SELECT COUNT(*) FROM {versions} WHERE "{parent}"=$1)-$3,0))"#
    );
    sqlx::query(&sql)
        .bind(id)
        .bind(active)
        .bind(MAX_VERSIONS)
        .execute(connection)
        .await?;
    Ok(created)
}

pub(super) async fn touch_parent(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
    author: Option<&str>,
    metadata: Option<&Value>,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE {} p SET "updatedAt"=now(),"updatedAtZ"=now(),"authorId"=COALESCE($6,p."authorId"),metadata=COALESCE($7,p.metadata) WHERE {SCOPED} AND p.id=$5"#,
        kind.table()
    );
    scoped(&sql, kind, scope)
        .bind(id)
        .bind(author)
        .bind(metadata)
        .execute(connection)
        .await
        .map(|_| ())
}

pub(super) async fn activate(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
    version: &str,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"UPDATE {} p SET "activeVersionId"=$6,status='published',"updatedAt"=now(),"updatedAtZ"=now() WHERE {SCOPED} AND p.id=$5"#,
        kind.table()
    );
    scoped(&sql, kind, scope)
        .bind(id)
        .bind(version)
        .execute(connection)
        .await
        .map(|_| ())
}

pub(super) async fn delete_parent(
    connection: &mut PgConnection,
    kind: Kind,
    scope: &Scope,
    id: &str,
) -> Result<(), Problem> {
    let sql = format!("DELETE FROM {} p WHERE {SCOPED} AND p.id=$5", kind.table());
    let deleted = scoped(&sql, kind, scope)
        .bind(id)
        .execute(&mut *connection)
        .await?;
    if deleted.rows_affected() == 0 {
        return Err(Problem::MissingResource(kind, id.to_owned()));
    }
    let sql = format!(
        r#"DELETE FROM {} WHERE "{}"=$1"#,
        kind.versions(),
        kind.parent_column()
    );
    sqlx::query(&sql).bind(id).execute(connection).await?;
    Ok(())
}

pub(super) async fn delete_version(
    connection: &mut PgConnection,
    kind: Kind,
    id: &str,
    version: &str,
) -> Result<(), sqlx::Error> {
    let sql = format!(
        r#"DELETE FROM {} WHERE id=$1 AND "{}"=$2"#,
        kind.versions(),
        kind.parent_column()
    );
    sqlx::query(&sql)
        .bind(version)
        .bind(id)
        .execute(connection)
        .await
        .map(|_| ())
}
