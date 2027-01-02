use std::{fmt::Display, future::Future, time::Duration};

use crate::memory::om::observation_groups::ObservationGroup;

#[derive(Clone, Copy, Debug)]
pub struct GroupToIndex<'a> {
    pub group: &'a ObservationGroup,
    pub thread_id: &'a str,
    pub observed_at: &'a str,
}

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

pub trait ObservationIndexer: Sync {
    type Error: Display + Send;

    fn index(&self, entry: IndexEntry<'_>) -> impl Future<Output = Result<(), Self::Error>> + Send;

    fn is_transient(&self, error: &Self::Error) -> bool;
}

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
    fn delay(&self, attempt: u32) -> Duration {
        let factor = match self.backoff_factor.checked_pow(attempt) {
            Some(value) => value,
            None => u32::MAX,
        };
        self.initial_delay
            .saturating_mul(factor)
            .min(self.max_delay)
    }
}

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
    for attempt in 0..=policy.max_retries {
        match indexer.index(entry).await {
            Ok(()) => return Ok(()),
            Err(error) => {
                if attempt >= policy.max_retries || !indexer.is_transient(&error) {
                    return Err(error);
                }
                tokio::time::sleep(policy.delay(attempt)).await;
            }
        }
    }
}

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
