#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChannelThread<'a> {
    pub adapter_name: &'a str,
    pub thread_id: &'a str,
    pub channel_id: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredThread {
    pub id: String,
    pub resource_id: String,
}

pub trait ThreadListing {
    fn list_first_by_metadata(&self, metadata: &[(&str, &str)]) -> Option<StoredThread>;
}

pub fn channel_metadata<'a>(thread: &ChannelThread<'a>) -> [(&'static str, &'a str); 3] {
    [
        ("channel_platform", thread.adapter_name),
        ("channel_externalThreadId", thread.thread_id),
        ("channel_externalChannelId", thread.channel_id),
    ]
}

pub fn find_internal_thread(
    store: Option<&dyn ThreadListing>,
    thread: &ChannelThread<'_>,
) -> Option<StoredThread> {
    store?.list_first_by_metadata(&channel_metadata(thread))
}
