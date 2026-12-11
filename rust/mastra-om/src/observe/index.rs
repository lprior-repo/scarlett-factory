//! `indexNewObservationGroups` (`@mastra/memory` `dist/src-CHDmfrJu.js:34151`): writes the vector
//! for each observation group a commit added. The observations are already committed, so a failed
//! write is reported in the summary and never fails the cycle.

use std::{fmt::Display, future::Future, time::Duration};

use mastra_memory::om::observation_groups::ObservationGroup;

/// One group to index, with the thread and time the dist passes alongside it.
#[derive(Clone, Copy, Debug)]
pub struct GroupToIndex<'a> {
    pub group: &'a ObservationGroup,
    pub thread_id: &'a str,
    pub observed_at: &'a str,
}

/// The callback payload (`onIndexObservations` argument in the dist).
#[derive(Clone, Copy, Debug)]
pub struct IndexEntry<'a> {
    pub text: &'a str,
    pub group_id: &'a str,
    pub range: &'a str,
    pub thread_id: &'a str,
    pub resource_id: &'a str,
    pub observed_at: &'a str,
    pub record_id: &'a str,
}

/// The embedding-store callback. The caller supplies the implementation.
pub trait ObservationIndexer: Sync {
    type Error: Display + Send;

    fn index(&self, entry: IndexEntry<'_>) -> impl Future<Output = Result<(), Self::Error>> + Send;

    /// Whether `error` is worth retrying (`isTransientLLMError` in the dist).
    fn is_transient(&self, error: &Self::Error) -> bool;
}

/// Retry policy for one group write (`RETRY_CONFIG` in the dist). `Default` holds the dist's
/// values, without its random jitter so replays are deterministic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub initial_delay: Duration,
    pub backoff_factor: u32,
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 8,
            initial_delay: Duration::from_millis(1_000),
            backoff_factor: 2,
            max_delay: Duration::from_millis(120_000),
        }
    }
}

impl RetryPolicy {
    /// `computeDelay` (`dist/src-CHDmfrJu.js:25050`) without jitter.
    fn delay(&self, attempt: u32) -> Duration {
        let factor = self.backoff_factor.checked_pow(attempt).unwrap_or(u32::MAX);
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }
}

/// What indexing one batch of groups did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IndexSummary {
    pub total: usize,
    pub failed: usize,
    pub first_error: Option<String>,
}

async fn index_with_retry<I: ObservationIndexer>(
    indexer: &I,
    entry: IndexEntry<'_>,
    policy: RetryPolicy,
) -> Result<(), I::Error> {
    let mut attempt = 0;
    loop {
        match indexer.index(entry).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                if attempt >= policy.max_retries || !indexer.is_transient(&error) {
                    return Err(error);
                }
                tokio::time::sleep(policy.delay(attempt)).await;
                attempt += 1;
            }
        }
    }
}

/// Indexes `groups` concurrently and isolates each failure, as `Promise.allSettled` does in the
/// dist. Nothing is written when `resource_id` is empty or there are no groups. `record_id` is the
/// generation the observations were committed to.
pub async fn index_new_observation_groups<I: ObservationIndexer>(
    indexer: &I,
    groups: &[GroupToIndex<'_>],
    resource_id: &str,
    record_id: &str,
    policy: RetryPolicy,
) -> IndexSummary {
    if resource_id.is_empty() || groups.is_empty() {
        return IndexSummary::default();
    }
    let results = futures_util::future::join_all(groups.iter().map(|item| {
        index_with_retry(
            indexer,
            IndexEntry {
                text: &item.group.content,
                group_id: &item.group.id,
                range: &item.group.range,
                thread_id: item.thread_id,
                resource_id,
                observed_at: item.observed_at,
                record_id,
            },
            policy,
        )
    }))
    .await;
    let mut summary = IndexSummary {
        total: groups.len(),
        ..IndexSummary::default()
    };
    for error in results.into_iter().filter_map(Result::err) {
        summary.failed += 1;
        summary.first_error.get_or_insert_with(|| error.to_string());
    }
    summary
}
