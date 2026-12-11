use async_trait::async_trait;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestChannel {
    pub platform: String,
    pub thread_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunRequest {
    pub channel: Option<RequestChannel>,
    pub controller_thread_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedChannel {
    pub platform: String,
    pub chat_thread_id: String,
}

#[async_trait]
pub trait ChannelLookup: Send + Sync {
    async fn linked_channel_for_thread(&self, thread_id: &str) -> Option<LinkedChannel>;
}

pub async fn slack_thread_of(
    request: &RunRequest,
    channels: Option<&dyn ChannelLookup>,
) -> Option<String> {
    if let Some(channel) = &request.channel {
        return (channel.platform == "slack").then(|| channel.thread_id.clone());
    }
    let thread_id = request
        .controller_thread_id
        .as_deref()
        .filter(|thread_id| !thread_id.is_empty())?;
    let linked = channels?.linked_channel_for_thread(thread_id).await?;
    (linked.platform == "slack").then_some(linked.chat_thread_id)
}
