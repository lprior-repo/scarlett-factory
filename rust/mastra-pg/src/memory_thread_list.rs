//! Paged, filtered thread listing with Mastra's validation and ordering rules.

use serde_json::{Map, Value};
use sqlx::{PgPool, Postgres, QueryBuilder};

use crate::memory_threads::{MemoryThread, MemoryThreadError, THREAD_COLUMNS, thread_from_row};
use crate::workflow_summary_list::PerPage;

const DEFAULT_PER_PAGE: i64 = 100;
const MAX_METADATA_KEY_LEN: usize = 128;
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;
const DISALLOWED_METADATA_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThreadOrderField {
    #[default]
    CreatedAt,
    UpdatedAt,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortDirection {
    Asc,
    #[default]
    Desc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ThreadOrder {
    pub field: ThreadOrderField,
    pub direction: SortDirection,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ThreadFilter<'a> {
    pub resource_id: Option<&'a str>,
    /// Each entry must match exactly: `metadata @> {key: value}`.
    pub metadata: Option<&'a Map<String, Value>>,
}

#[derive(Clone, Copy, Debug)]
pub struct ThreadListArgs<'a> {
    pub page: i64,
    /// `None` means the default page size.
    pub per_page: Option<PerPage>,
    pub order_by: ThreadOrder,
    pub filter: ThreadFilter<'a>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MemoryThreadPage {
    pub threads: Vec<MemoryThread>,
    pub total: i64,
    pub page: i64,
    pub per_page: PerPage,
    pub has_more: bool,
}

/// Lists threads newest-first by default; metadata keys are validated after pagination.
pub async fn list_threads(
    pool: &PgPool,
    args: ThreadListArgs<'_>,
) -> Result<MemoryThreadPage, MemoryThreadError> {
    let per_page = args.per_page.unwrap_or(PerPage::Count(DEFAULT_PER_PAGE));
    validate_pagination(args.page, per_page)?;
    validate_metadata_keys(args.filter.metadata)?;
    let total = count_threads(pool, args.filter).await?;
    let page_out = |threads, has_more| MemoryThreadPage {
        threads,
        total,
        page: args.page,
        per_page,
        has_more,
    };
    if total == 0 {
        return Ok(page_out(Vec::new(), false));
    }
    let (limit, offset) = match per_page {
        PerPage::All => (total, 0),
        PerPage::Count(n) => (n, args.page * n),
    };
    let threads = fetch_page(pool, args, limit, offset).await?;
    let has_more = match per_page {
        PerPage::All => false,
        PerPage::Count(n) => offset + n < total,
    };
    Ok(page_out(threads, has_more))
}

fn is_safe_integer(n: i64) -> bool {
    n.unsigned_abs() <= MAX_SAFE_INTEGER.unsigned_abs()
}

/// Mirrors `validatePaginationInput` + `validatePagination`: perPage is checked
/// first, then page, and only then the zero-size early return and offset overflow.
fn validate_pagination(page: i64, per_page: PerPage) -> Result<(), MemoryThreadError> {
    let invalid = |msg: &str| MemoryThreadError::InvalidArgument(msg.to_owned());
    let n = match per_page {
        PerPage::All if page != 0 => return Err(invalid("page must be 0 when perPage is false")),
        PerPage::All => return Ok(()),
        PerPage::Count(n) => n,
    };
    if !is_safe_integer(n) {
        return Err(invalid("perPage must be false or a safe integer"));
    }
    if n < 0 {
        return Err(invalid("perPage must be >= 0"));
    }
    if !is_safe_integer(page) || page < 0 {
        return Err(invalid("page must be >= 0"));
    }
    if n == 0 {
        return Ok(());
    }
    match page.checked_mul(n) {
        Some(offset) if offset <= MAX_SAFE_INTEGER => Ok(()),
        _ => Err(invalid("page value too large")),
    }
}

fn validate_metadata_keys(metadata: Option<&Map<String, Value>>) -> Result<(), MemoryThreadError> {
    for key in metadata.into_iter().flat_map(Map::keys) {
        if DISALLOWED_METADATA_KEYS.contains(&key.as_str()) || !is_valid_metadata_key(key) {
            return Err(MemoryThreadError::InvalidArgument(format!(
                "Invalid metadata key: \"{key}\". Keys must start with a letter or underscore and contain only alphanumeric characters and underscores."
            )));
        }
        if key.len() > MAX_METADATA_KEY_LEN {
            return Err(MemoryThreadError::InvalidArgument(format!(
                "Metadata key \"{key}\" exceeds maximum length of {MAX_METADATA_KEY_LEN} characters."
            )));
        }
    }
    Ok(())
}

/// `^[a-zA-Z_][a-zA-Z0-9_]*$`
fn is_valid_metadata_key(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Pushes `WHERE` predicates shared by the count and page queries.
fn push_filter(qb: &mut QueryBuilder<'_, Postgres>, filter: ThreadFilter<'_>) {
    qb.push(" WHERE TRUE");
    if let Some(resource_id) = filter.resource_id {
        qb.push(r#" AND "resourceId" = "#)
            .push_bind(resource_id.to_owned());
    }
    for (key, value) in filter.metadata.into_iter().flatten() {
        let mut containment = Map::new();
        containment.insert(key.clone(), value.clone());
        qb.push(" AND metadata::jsonb @> ")
            .push_bind(Value::Object(containment));
    }
}

async fn count_threads(pool: &PgPool, filter: ThreadFilter<'_>) -> Result<i64, MemoryThreadError> {
    let mut qb = QueryBuilder::new("SELECT COUNT(*) FROM public.mastra_threads");
    push_filter(&mut qb, filter);
    Ok(qb.build_query_scalar::<i64>().fetch_one(pool).await?)
}

async fn fetch_page(
    pool: &PgPool,
    args: ThreadListArgs<'_>,
    limit: i64,
    offset: i64,
) -> Result<Vec<MemoryThread>, MemoryThreadError> {
    let mut qb = QueryBuilder::new(format!(
        "SELECT {THREAD_COLUMNS} FROM public.mastra_threads"
    ));
    push_filter(&mut qb, args.filter);
    let (column, direction) = order_sql(args.order_by);
    qb.push(format!(
        " ORDER BY COALESCE(\"{column}Z\", \"{column}\") {direction}, \"id\" {direction} LIMIT "
    ))
    .push_bind(limit)
    .push(" OFFSET ")
    .push_bind(offset);
    let rows = qb.build().fetch_all(pool).await?;
    rows.iter().map(thread_from_row).collect()
}

/// Both values are static identifiers and keywords, never caller text.
fn order_sql(order: ThreadOrder) -> (&'static str, &'static str) {
    let column = match order.field {
        ThreadOrderField::CreatedAt => "createdAt",
        ThreadOrderField::UpdatedAt => "updatedAt",
    };
    let direction = match order.direction {
        SortDirection::Asc => "ASC",
        SortDirection::Desc => "DESC",
    };
    (column, direction)
}
