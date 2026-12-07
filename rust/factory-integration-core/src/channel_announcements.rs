//! Port of `integrations/channel-thread-announcements.ts`: posts a pull
//! request's link into the chat thread a session is linked to.
//!
//! On Slack a merge also adds a check reaction to the thread's first message.
//! Slack thread ids are `slack:<channel>:<thread ts>`, and that ts is the
//! first message's ts.

use crate::Failure;

/// Celebratory merged-PR lines, each with a `{url}` placeholder. One is picked
/// per merge. Unicode emoji render on every chat platform.
pub const MERGED_MESSAGES: [&str; 15] = [
    "🎉 Merged! {url} is officially in.",
    "✨ {url} merged. Another one in the books!",
    "🙌 That's a wrap. {url} just merged.",
    "✅ Done and done. {url} is merged.",
    "🥳 It's in! {url} merged.",
    "💪 Nice work, everyone. {url} made it in.",
    "🏁 Crossed the finish line: {url} merged.",
    "🌟 {url} merged. Great work!",
    "👏 And it's in! {url} just merged.",
    "🚀 {url} merged. Onward!",
    "🏆 Another win: {url} is merged.",
    "🎊 Merged! {url} is part of the codebase now.",
    "💯 Signed, sealed, merged: {url}",
    "🎯 Nailed it. {url} merged.",
    "🌱 {url} merged. The codebase grows!",
];

/// The emoji added to a Slack thread's first message on merge.
pub const MERGED_REACTION: &str = "white_check_mark";

/// Which milestone a pull request reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Milestone {
    Opened,
    Merged,
}

/// The rendered chat thread a session announces into.
pub trait ChannelRender {
    /// The chat thread id, `<platform>:<channel>:<root ts>` on Slack.
    fn thread_id(&self) -> &str;
    fn post(&self, markdown: &str) -> Result<(), Failure>;
    fn add_reaction(&self, thread_id: &str, message_ts: &str, emoji: &str) -> Result<(), Failure>;
}

/// The channel layer that renders a thread. `Ok(None)` means the thread has no
/// render context and nothing is posted.
pub trait ChannelSink {
    fn build_render_context_for_thread(
        &self,
        thread_id: &str,
    ) -> Result<Option<Box<dyn ChannelRender + '_>>, Failure>;
}

/// The merged template for `index`, with `{url}` filled in. An index past the
/// table wraps, so every index names a template.
pub fn merged_message(index: usize, url: &str) -> String {
    MERGED_MESSAGES[index % MERGED_MESSAGES.len()].replace("{url}", url)
}

/// The template index for a uniform sample in `[0, 1)`, as `floor(r * 15)`.
pub fn merged_index(random: f64) -> usize {
    (random * MERGED_MESSAGES.len() as f64).floor() as usize
}

/// Post the milestone into the session's thread. `random` is the uniform
/// sample that picks the merged template.
pub fn announce_pull_request(
    channels: Option<&dyn ChannelSink>,
    thread_id: &str,
    milestone: Milestone,
    url: &str,
    random: f64,
) -> Result<(), Failure> {
    let Some(channels) = channels else {
        return Ok(());
    };
    let Some(render) = channels.build_render_context_for_thread(thread_id)? else {
        return Ok(());
    };
    let markdown = match milestone {
        Milestone::Merged => merged_message(merged_index(random), url),
        Milestone::Opened => format!("Pull request opened: {url}"),
    };
    render.post(&markdown)?;

    let chat_thread = render.thread_id();
    let mut parts = chat_thread.split(':');
    let platform = parts.next();
    let root_ts = parts.nth(1).filter(|ts| !ts.is_empty());
    let reacts = milestone == Milestone::Merged && platform == Some("slack");
    if let Some(ts) = root_ts.filter(|_| reacts) {
        render.add_reaction(chat_thread, ts, MERGED_REACTION)?;
    }
    Ok(())
}
