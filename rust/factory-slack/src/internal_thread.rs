//! `findInternalThread` (`integrations/slack/slack.js`): the internal Mastra thread
//! the framework created for a Slack channel conversation. The handler's thread id
//! is the platform id (`slack:C123:ts`), not the internal id, so the lookup matches
//! the channel metadata on the stored thread.
//!
//! The memory store is supplied through [`ThreadListing`]. `None` stands for both
//! a missing storage and a missing memory store, which the JS treats as no thread.

/// The platform thread the handler received.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelThread<'a> {
    pub adapter_name: &'a str,
    pub thread_id: &'a str,
    pub channel_id: &'a str,
}

/// A stored thread row: the fields the Slack integration reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredThread {
    pub id: String,
    pub resource_id: String,
}

/// The memory store's `listThreads` with a metadata filter and `perPage: 1`.
pub trait ThreadListing {
    /// The first thread whose metadata matches every `(key, value)` pair, if any.
    fn list_first_by_metadata(&self, metadata: &[(&str, &str)]) -> Option<StoredThread>;
}

/// The metadata filter `findInternalThread` sends to the store.
pub fn channel_metadata<'a>(thread: &ChannelThread<'a>) -> [(&'static str, &'a str); 3] {
    [
        ("channel_platform", thread.adapter_name),
        ("channel_externalThreadId", thread.thread_id),
        ("channel_externalChannelId", thread.channel_id),
    ]
}

/// `threads[0] ?? null` over the store's filtered listing; no store means no thread.
pub fn find_internal_thread(
    store: Option<&dyn ThreadListing>,
    thread: &ChannelThread<'_>,
) -> Option<StoredThread> {
    store?.list_first_by_metadata(&channel_metadata(thread))
}
