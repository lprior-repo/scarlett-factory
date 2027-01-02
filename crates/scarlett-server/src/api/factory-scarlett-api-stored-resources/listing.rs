use axum::body::{Body, Bytes};
use futures_util::stream;
use serde_json::Value;
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgRow};

use super::kind::Kind;
use super::problem::Problem;
use super::query::{ListQuery, Order, Page};
use super::scope::Scope;
use super::store::{
    self, Resolution, SCOPED, Version, resolved_row, resolved_select, scoped, version_columns,
};

const ROW_CHUNK: usize = 128;
const FETCH: &str = "FETCH 128 FROM stored_page";
const FILTER: &str = r#"($5::text IS NULL OR p.status=$5) AND ($6::text IS NULL OR p."authorId"=$6)
    AND ($7::jsonb IS NULL OR NOT EXISTS (SELECT 1 FROM jsonb_each($7) f WHERE p.metadata -> f.key IS DISTINCT FROM f.value))"#;

type Shape = fn(Kind, &PgRow) -> Result<Value, sqlx::Error>;

fn version_row(_: Kind, row: &PgRow) -> Result<Value, sqlx::Error> {
    Version::from_row(row).map(|version| version.record)
}

struct Rows {
    transaction: Transaction<'static, Postgres>,
    kind: Kind,
    shape: Shape,
    started: bool,
}

impl Rows {
    async fn chunk(&mut self, output: &mut Vec<u8>) -> Result<bool, sqlx::Error> {
        let rows = sqlx::query(FETCH).fetch_all(&mut *self.transaction).await?;
        for row in &rows {
            if self.started {
                output.push(b',');
            }
            self.started = true;
            serde_json::to_writer(&mut *output, &(self.shape)(self.kind, row)?)
                .map_err(|error| sqlx::Error::Encode(error.into()))?;
        }
        Ok(rows.len() == ROW_CHUNK)
    }
}

async fn snapshot(pool: &PgPool) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
    let mut transaction = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *transaction)
        .await?;
    Ok(transaction)
}

async fn respond(key: &str, total: u64, page: Page, mut rows: Rows) -> Result<Body, Problem> {
    let mut output = format!(
        r#"{{"total":{total},"page":{},"perPage":{},"hasMore":{},"{key}":["#,
        page.number,
        page.size,
        page.offset + page.size < total
    )
    .into_bytes();
    if !rows.chunk(&mut output).await? {
        output.extend_from_slice(b"]}");
        return Ok(Body::from(output));
    }
    Ok(Body::from_stream(stream::try_unfold(
        (Some(rows), Some(output)),
        |(rows, head)| async move {
            if let Some(head) = head {
                return Ok::<_, sqlx::Error>(Some((Bytes::from(head), (rows, None))));
            }
            let Some(mut rows) = rows else {
                return Ok(None);
            };
            let mut output = Vec::new();
            let more = rows.chunk(&mut output).await?;
            if !more {
                output.extend_from_slice(b"]}");
            }
            Ok(Some((Bytes::from(output), (more.then_some(rows), None))))
        },
    )))
}

fn paging(page: Page) -> Result<(i64, i64), Problem> {
    Ok((
        i64::try_from(page.size).map_err(|_| Problem::PageOverflow)?,
        i64::try_from(page.offset).map_err(|_| Problem::PageOverflow)?,
    ))
}

pub(super) async fn resources(
    pool: &PgPool,
    kind: Kind,
    scope: &Scope,
    query: &ListQuery,
) -> Result<Body, Problem> {
    let mut transaction = snapshot(pool).await?;
    let sql = format!(
        "SELECT COUNT(*) AS total FROM {} p WHERE {SCOPED} AND {FILTER}",
        kind.table()
    );
    let total: i64 = scoped(&sql, kind, scope)
        .bind(query.status)
        .bind(query.author.as_deref())
        .bind(query.metadata.as_ref())
        .fetch_one(&mut *transaction)
        .await?
        .try_get("total")?;
    let (limit, offset) = paging(query.page)?;
    let sql = format!(
        r#"DECLARE stored_page NO SCROLL CURSOR FOR {} WHERE {SCOPED} AND {FILTER} ORDER BY p."{}Z" {},p.id ASC LIMIT $8 OFFSET $9"#,
        resolved_select(kind, Resolution::for_list(query.status)),
        query.order.column,
        query.order.direction
    );
    scoped(&sql, kind, scope)
        .bind(query.status)
        .bind(query.author.as_deref())
        .bind(query.metadata.as_ref())
        .bind(limit)
        .bind(offset)
        .execute(&mut *transaction)
        .await?;
    let rows = Rows {
        transaction,
        kind,
        shape: resolved_row,
        started: false,
    };
    respond(
        kind.collection_key(),
        total.unsigned_abs(),
        query.page,
        rows,
    )
    .await
}

pub(super) async fn versions(
    pool: &PgPool,
    kind: Kind,
    scope: &Scope,
    id: &str,
    page: Page,
    order: Order,
) -> Result<Body, Problem> {
    let mut transaction = snapshot(pool).await?;
    if !store::parent_exists(&mut transaction, kind, scope, id).await? {
        return Err(Problem::MissingParent(kind, id.to_owned()));
    }
    let source = format!(
        r#"FROM {} v JOIN {} p ON p.id=v."{}" WHERE {SCOPED} AND p.id=$5"#,
        kind.versions(),
        kind.table(),
        kind.parent_column()
    );
    let sql = format!("SELECT COUNT(*) AS total {source}");
    let total: i64 = scoped(&sql, kind, scope)
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?
        .try_get("total")?;
    let (limit, offset) = paging(page)?;
    let column = match order.column {
        "createdAt" => "createdAtZ",
        other => other,
    };
    let sql = format!(
        r#"DECLARE stored_page NO SCROLL CURSOR FOR SELECT {} {source} ORDER BY v."{column}" {},v.id ASC LIMIT $6 OFFSET $7"#,
        version_columns(),
        order.direction
    );
    scoped(&sql, kind, scope)
        .bind(id)
        .bind(limit)
        .bind(offset)
        .execute(&mut *transaction)
        .await?;
    let rows = Rows {
        transaction,
        kind,
        shape: version_row,
        started: false,
    };
    respond("versions", total.unsigned_abs(), page, rows).await
}
