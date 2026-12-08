//! Paged, filtered message listing with Mastra's validation, totals and include windows.

use std::collections::HashSet;

use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::locale_order::id_collator;
use crate::memory_message_include::{IncludeSpec, include_windows};
use crate::memory_message_query::{
    DateRange, MessageFilter, count_rows, fetch_page, matches_metadata,
};
use crate::memory_messages::{MemoryMessage, listed};
use crate::memory_threads::MemoryThreadError;
use crate::workflow_summary_list::PerPage;

const DISALLOWED_METADATA_KEYS: [&str; 3] = ["__proto__", "prototype", "constructor"];

/// One list request as the caller supplies it.
#[derive(Clone, Debug)]
pub struct MessageListArgs<'a> {
    pub thread_ids: &'a [String],
    pub resource_id: Option<&'a str>,
    pub date_range: Option<DateRange<'a>>,
    pub metadata: Option<&'a Map<String, Value>>,
    pub page: i64,
    pub per_page: PerPage,
    pub desc: bool,
    pub include_total: bool,
    pub include: &'a [IncludeSpec<'a>],
}

/// One page of messages plus the paging facts Mastra reports.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryMessagePage {
    pub messages: Vec<MemoryMessage>,
    pub total: i64,
    pub page: i64,
    pub per_page: PerPage,
    pub has_more: bool,
}

/// Validates and lists one page; include windows are appended and sorted in with it.
pub async fn list_messages(
    pool: &PgPool,
    args: &MessageListArgs<'_>,
) -> Result<MemoryMessagePage, MemoryThreadError> {
    validate_args(args)?;
    let filter = MessageFilter {
        thread_ids: args.thread_ids,
        resource_id: args.resource_id,
        date_range: args.date_range,
        desc: args.desc,
    };
    // Mastra treats an empty metadata object as no metadata filter at all.
    let metadata = args.metadata.filter(|m| !m.is_empty());
    let page = match metadata {
        Some(metadata) => paged_by_metadata(pool, &filter, metadata, args).await?,
        None => paged_in_sql(pool, &filter, args).await?,
    };
    let extra = include_windows(pool, args.include, args.resource_id).await?;
    let messages = merge_includes(page.rows, extra, args.desc)?;
    let has_more = match page.more {
        MoreRule::As(value) => value,
        MoreRule::UnlessAllReturned(value) => {
            value && !all_returned(&messages, args.thread_ids, page.total)
        }
    };
    Ok(MemoryMessagePage {
        messages: messages.into_iter().map(listed).collect(),
        total: page.total,
        page: args.page,
        per_page: args.per_page,
        has_more,
    })
}

/// One page's rows and total, plus how Mastra derives `hasMore` for its path.
struct PageParts {
    rows: Vec<MemoryMessage>,
    total: i64,
    more: MoreRule,
}

impl PageParts {
    fn empty() -> Self {
        Self {
            rows: Vec::new(),
            total: 0,
            more: MoreRule::As(false),
        }
    }
}

/// `UnlessAllReturned` paths only report more pages while some thread rows are still unseen.
#[derive(Clone, Copy)]
enum MoreRule {
    As(bool),
    UnlessAllReturned(bool),
}

fn all_returned(messages: &[MemoryMessage], thread_ids: &[String], total: i64) -> bool {
    messages
        .iter()
        .filter(|m| thread_ids.contains(&m.thread_id))
        .count() as i64
        >= total
}

async fn paged_in_sql(
    pool: &PgPool,
    filter: &MessageFilter<'_>,
    args: &MessageListArgs<'_>,
) -> Result<PageParts, MemoryThreadError> {
    match args.per_page {
        PerPage::All => {
            let (rows, _) = fetch_page(pool, filter, None, 0, false).await?;
            let total = rows.len() as i64;
            Ok(PageParts {
                rows,
                total,
                more: MoreRule::As(false),
            })
        }
        PerPage::Count(0) => Ok(PageParts::empty()),
        PerPage::Count(n) if args.include_total => {
            page_with_total(pool, filter, args.page * n, n).await
        }
        PerPage::Count(n) => page_peeked(pool, filter, args.page * n, n).await,
    }
}

/// Page and total under one REPEATABLE READ snapshot, so an empty page past the end
/// reports a count that describes the same rows the page was read from.
async fn page_with_total(
    pool: &PgPool,
    filter: &MessageFilter<'_>,
    offset: i64,
    n: i64,
) -> Result<PageParts, MemoryThreadError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ")
        .execute(&mut *tx)
        .await?;
    let (rows, total) = fetch_page(&mut *tx, filter, Some(n), offset, true).await?;
    let total = match total {
        Some(total) => total,
        None if offset == 0 => 0,
        None => count_rows(&mut *tx, filter).await?,
    };
    tx.commit().await?;
    Ok(PageParts {
        rows,
        total,
        more: MoreRule::UnlessAllReturned(offset + n < total),
    })
}

/// Peeks one row past the page instead of counting; the total is then only what was seen.
async fn page_peeked(
    pool: &PgPool,
    filter: &MessageFilter<'_>,
    offset: i64,
    n: i64,
) -> Result<PageParts, MemoryThreadError> {
    let (mut rows, _) = fetch_page(pool, filter, Some(n + 1), offset, false).await?;
    let has_more = rows.len() as i64 > n;
    rows.truncate(n as usize);
    let total = offset + rows.len() as i64;
    Ok(PageParts {
        rows,
        total,
        more: MoreRule::As(has_more),
    })
}

async fn paged_by_metadata(
    pool: &PgPool,
    filter: &MessageFilter<'_>,
    metadata: &Map<String, Value>,
    args: &MessageListArgs<'_>,
) -> Result<PageParts, MemoryThreadError> {
    let (all, _) = fetch_page(pool, filter, None, 0, false).await?;
    let matched: Vec<MemoryMessage> = all
        .into_iter()
        .filter(|m| matches_metadata(m, metadata))
        .collect();
    let total = matched.len() as i64;
    match args.per_page {
        PerPage::All => Ok(PageParts {
            rows: matched,
            total,
            more: MoreRule::As(false),
        }),
        PerPage::Count(0) => Ok(PageParts::empty()),
        PerPage::Count(n) => {
            let offset = args.page * n;
            let rows = matched
                .into_iter()
                .skip(offset as usize)
                .take(n as usize)
                .collect();
            Ok(PageParts {
                rows,
                total,
                more: MoreRule::As(offset + n < total),
            })
        }
    }
}

/// Page rows first, then include windows not already present; sorted like the list query.
fn merge_includes(
    page: Vec<MemoryMessage>,
    extra: Vec<MemoryMessage>,
    desc: bool,
) -> Result<Vec<MemoryMessage>, MemoryThreadError> {
    let collator = id_collator()?;
    let collator = collator.as_borrowed();
    let mut seen: HashSet<String> = page.iter().map(|m| m.id.clone()).collect();
    let mut out = page;
    for message in extra {
        if seen.insert(message.id.clone()) {
            out.push(message);
        }
    }
    out.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| collator.compare(&a.id, &b.id))
    });
    if desc {
        out.reverse();
    }
    Ok(out)
}

fn validate_args(args: &MessageListArgs<'_>) -> Result<(), MemoryThreadError> {
    let invalid = |msg: &str| MemoryThreadError::InvalidArgument(msg.to_owned());
    if args.thread_ids.is_empty() || args.thread_ids.iter().any(String::is_empty) {
        return Err(invalid(
            "threadId must be a non-empty string or array of non-empty strings",
        ));
    }
    if args.page < 0 {
        return Err(invalid("Page number must be non-negative"));
    }
    if matches!(args.per_page, PerPage::Count(n) if n < 0) {
        return Err(invalid("perPage must be >= 0"));
    }
    if let Some(metadata) = args.metadata {
        validate_metadata(metadata)?;
    }
    Ok(())
}

/// Mastra's metadata filter contract: safe identifier keys and scalar values only.
fn validate_metadata(metadata: &Map<String, Value>) -> Result<(), MemoryThreadError> {
    for (key, value) in metadata {
        if !is_safe_metadata_key(key) || DISALLOWED_METADATA_KEYS.contains(&key.as_str()) {
            return Err(MemoryThreadError::InvalidArgument(format!(
                "Invalid metadata filter key \"{key}\"."
            )));
        }
        if matches!(value, Value::Array(_) | Value::Object(_)) {
            return Err(MemoryThreadError::InvalidArgument(format!(
                "Invalid metadata filter value for key \"{key}\". Values must be string, finite number, boolean, or null."
            )));
        }
    }
    Ok(())
}

fn is_safe_metadata_key(key: &str) -> bool {
    key.len() <= 128
        && key
            .char_indices()
            .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit()))
}
