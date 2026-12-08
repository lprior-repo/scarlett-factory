//! Paged, filtered message listing with Mastra's validation, totals and include windows.

use std::collections::HashSet;

use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::memory_message_include::{IncludeSpec, include_windows};
use crate::memory_message_query::{
    DateRange, MessageFilter, count_rows, fetch_rows, matches_metadata,
};
use crate::memory_messages::MemoryMessage;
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
    let (rows, total, has_more) = match args.metadata {
        Some(metadata) => paged_by_metadata(pool, &filter, metadata, args).await?,
        None => paged_in_sql(pool, &filter, args).await?,
    };
    let extra = include_windows(pool, args.include, args.resource_id).await?;
    let messages = merge_includes(rows, extra, args.desc);
    let all_returned = messages
        .iter()
        .filter(|m| args.thread_ids.contains(&m.thread_id))
        .count() as i64
        >= total;
    Ok(MemoryMessagePage {
        messages,
        total,
        page: args.page,
        per_page: args.per_page,
        has_more: has_more && !all_returned,
    })
}

type PageParts = (Vec<MemoryMessage>, i64, bool);

async fn paged_in_sql(
    pool: &PgPool,
    filter: &MessageFilter<'_>,
    args: &MessageListArgs<'_>,
) -> Result<PageParts, MemoryThreadError> {
    match args.per_page {
        PerPage::All => {
            let rows = fetch_rows(pool, filter, None, 0).await?;
            let total = rows.len() as i64;
            Ok((rows, total, false))
        }
        PerPage::Count(0) => Ok((Vec::new(), 0, false)),
        PerPage::Count(n) => {
            let offset = args.page * n;
            if args.include_total {
                let total = count_rows(pool, filter).await?;
                let rows = fetch_rows(pool, filter, Some(n), offset).await?;
                Ok((rows, total, offset + n < total))
            } else {
                let mut rows = fetch_rows(pool, filter, Some(n + 1), offset).await?;
                let has_more = rows.len() as i64 > n;
                rows.truncate(n as usize);
                let total = offset + rows.len() as i64;
                Ok((rows, total, has_more))
            }
        }
    }
}

async fn paged_by_metadata(
    pool: &PgPool,
    filter: &MessageFilter<'_>,
    metadata: &Map<String, Value>,
    args: &MessageListArgs<'_>,
) -> Result<PageParts, MemoryThreadError> {
    let matched: Vec<MemoryMessage> = fetch_rows(pool, filter, None, 0)
        .await?
        .into_iter()
        .filter(|m| matches_metadata(m, metadata))
        .collect();
    match args.per_page {
        PerPage::All => {
            let total = matched.len() as i64;
            Ok((matched, total, false))
        }
        PerPage::Count(0) => Ok((Vec::new(), 0, false)),
        PerPage::Count(n) => {
            let total = matched.len() as i64;
            let offset = args.page * n;
            let rows = matched
                .into_iter()
                .skip(offset as usize)
                .take(n as usize)
                .collect();
            Ok((rows, total, offset + n < total))
        }
    }
}

/// Page rows first, then include windows not already present; sorted like the list query.
fn merge_includes(
    page: Vec<MemoryMessage>,
    extra: Vec<MemoryMessage>,
    desc: bool,
) -> Vec<MemoryMessage> {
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
            .then_with(|| a.id.cmp(&b.id))
    });
    if desc {
        out.reverse();
    }
    out
}

fn validate_args(args: &MessageListArgs<'_>) -> Result<(), MemoryThreadError> {
    let invalid = |msg: &str| MemoryThreadError::InvalidArgument(msg.to_owned());
    if args.thread_ids.is_empty() || args.thread_ids.iter().any(String::is_empty) {
        return Err(invalid(
            "threadId must be a non-empty string or array of non-empty strings",
        ));
    }
    if let Some(metadata) = args.metadata {
        for key in metadata.keys() {
            if DISALLOWED_METADATA_KEYS.contains(&key.as_str()) {
                return Err(invalid(&format!("Invalid metadata filter key \"{key}\".")));
            }
        }
    }
    if matches!(args.per_page, PerPage::Count(n) if n < 0) {
        return Err(invalid("perPage must be >= 0"));
    }
    if args.page < 0 {
        return Err(invalid("Page number must be non-negative"));
    }
    Ok(())
}
