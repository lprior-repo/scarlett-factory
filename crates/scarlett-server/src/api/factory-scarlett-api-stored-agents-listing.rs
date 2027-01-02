use axum::{
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};

use super::{merged, native_json, storage_failure};
use crate::units::{
    factory_scarlett_api_agents::registry,
    parity::mastra::{
        stored_query::{Order, Page, QueryReader},
        stored_scope::{AuthorFilter, StoredResource, StoredScope},
    },
};

pub(super) const PAGE_SIZE: i64 = 100;

struct Listing {
    status: &'static str,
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
            status: reader.status().unwrap_or("published"),
            page: reader.page(PAGE_SIZE),
            order: reader.order(&["createdAt", "updatedAt"], "createdAt", false),
            filter: scope.author_filter(StoredResource::Agents, author.as_deref(), public_only),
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
         AND f.\"entityType\"='agent' AND f.\"entityId\"=a.id AND f.\"userId\"=",
    )
    .push_bind(user_id.to_owned())
    .push(")");
}

async fn fetch(
    pool: &PgPool,
    scope: &StoredScope,
    listing: &Listing,
) -> Result<(Vec<Value>, i64), sqlx::Error> {
    let registered: Vec<String> = registry()["agents"]
        .as_object()
        .map(|agents| agents.keys().cloned().collect())
        .unwrap_or_default();
    let mut sql = QueryBuilder::<Postgres>::new("WITH eligible AS (SELECT a.*,");
    push_favorite(&mut sql, scope.user_id());
    sql.push(" AS is_favorited FROM scarlett_agents a WHERE ");
    scope.push(&mut sql, "a");
    sql.push(" AND a.status=")
        .push_bind(listing.status)
        .push(" AND NOT (a.id=ANY(")
        .push_bind(registered)
        .push("))");
    listing.filter.push(&mut sql, StoredResource::Agents);
    if let Some(metadata) = &listing.metadata {
        sql.push(" AND a.metadata @> ").push_bind(metadata);
    }
    if listing.favorited_only {
        let subject = listing.favorite_subject.as_deref();
        sql.push(" AND ");
        push_favorite(&mut sql, subject.unwrap_or(scope.user_id()));
    }
    let Order { field, direction } = listing.order;
    sql.push(format!(
        "), total AS (SELECT COUNT(*) AS total FROM eligible), \
         page AS (SELECT * FROM eligible ORDER BY \"{field}\" {direction},id ASC LIMIT "
    ))
    .push_bind(listing.page.per_page)
    .push(" OFFSET ")
    .push_bind(listing.page.offset())
    .push(
        ") SELECT CASE WHEN page.id IS NOT NULL THEN to_jsonb(page)-'is_favorited' END AS parent,\
         v.version,page.is_favorited,total.total FROM total LEFT JOIN page ON TRUE \
         LEFT JOIN LATERAL (SELECT to_jsonb(v) AS version FROM scarlett_agent_versions v \
         WHERE v.org_id=page.org_id AND v.project_id=page.project_id AND v.\"agentId\"=page.id ORDER BY (",
    )
    .push_bind(listing.status != "draft")
    .push(format!(
        " AND v.id=page.\"activeVersionId\") IS TRUE DESC,v.\"versionNumber\" DESC LIMIT 1) v ON TRUE \
         ORDER BY page.\"{field}\" {direction} NULLS LAST,page.id ASC NULLS LAST"
    ));
    let rows = sql.build().fetch_all(pool).await?;
    let total = rows
        .first()
        .map(|row| row.try_get("total"))
        .transpose()?
        .unwrap_or_default();
    let mut agents = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(mut agent) = row.try_get::<Option<Value>, _>("parent")? else {
            continue;
        };
        let version: Option<Value> = row.try_get("version")?;
        merged(&mut agent, version.as_ref());
        let favorited = listing.favorited_only || row.try_get("is_favorited")?;
        if let Some(record) = agent.as_object_mut() {
            record.insert("isFavorited".to_owned(), Value::Bool(favorited));
        }
        agents.push(agent);
    }
    Ok((agents, total))
}

pub(super) async fn collection(
    pool: &PgPool,
    scope: &StoredScope,
    query: Option<&str>,
    headers: &HeaderMap,
) -> Response {
    let listing = match Listing::parse(query, scope, headers) {
        Ok(listing) => listing,
        Err(refused) => return *refused,
    };
    match fetch(pool, scope, &listing).await {
        Ok((agents, total)) => native_json(
            StatusCode::OK,
            json!({
                "agents":agents,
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
