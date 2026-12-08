//! `integrations/slack/slack-thread.js`: `slackThreadOf`, the run's Slack thread with its chat thread
//! id when known, or `None` when the run is not on a Slack thread. A run started from Slack says so
//! on its request context; a web prompt or a woken run on a Slack-linked session costs one thread
//! read through the channel lookup.

use async_trait::async_trait;

/// The channel stamped on the run's request context (`requestContext.get("channel")`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestChannel {
    pub platform: String,
    pub thread_id: String,
}

/// What the run's request context carries: its channel and its controller's thread id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunRequest {
    pub channel: Option<RequestChannel>,
    pub controller_thread_id: Option<String>,
}

/// The channel linked to a chat thread: its platform and its chat thread id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkedChannel {
    pub platform: String,
    pub chat_thread_id: String,
}

/// `deps.channels?.()?.buildChannelContextForThread(threadId)`: `None` when no channel is linked.
#[async_trait]
pub trait ChannelLookup: Send + Sync {
    async fn linked_channel_for_thread(&self, thread_id: &str) -> Option<LinkedChannel>;
}

/// The chat thread id of the run's Slack thread, or `None` when it is not on one.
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
