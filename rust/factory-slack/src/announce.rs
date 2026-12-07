//! Pull-request announcements (`channel-thread-announcements.js`). The random
//! choice of merge line is the caller's: `announcement` takes the index.
//! Posting to the chat thread and adding the reaction are the caller's I/O.

/// Celebratory lines for a merged pull request, in the original's order.
pub const MERGED_MESSAGE_COUNT: usize = 15;

/// The merged line at `index` for `url`; `None` past the end.
pub fn merged_message(index: usize, url: &str) -> Option<String> {
    let line = match index {
        0 => format!("🎉 Merged! {url} is officially in."),
        1 => format!("✨ {url} merged. Another one in the books!"),
        2 => format!("🙌 That's a wrap. {url} just merged."),
        3 => format!("✅ Done and done. {url} is merged."),
        4 => format!("🥳 It's in! {url} merged."),
        5 => format!("💪 Nice work, everyone. {url} made it in."),
        6 => format!("🏁 Crossed the finish line: {url} merged."),
        7 => format!("🌟 {url} merged. Great work!"),
        8 => format!("👏 And it's in! {url} just merged."),
        9 => format!("🚀 {url} merged. Onward!"),
        10 => format!("🏆 Another win: {url} is merged."),
        11 => format!("🎊 Merged! {url} is part of the codebase now."),
        12 => format!("💯 Signed, sealed, merged: {url}"),
        13 => format!("🎯 Nailed it. {url} merged."),
        14 => format!("🌱 {url} merged. The codebase grows!"),
        _ => return None,
    };
    Some(line)
}

/// What a PR milestone posts into a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announcement {
    pub markdown: String,
    /// Root message timestamp to react ✅ on: set only for a merge on a Slack thread.
    pub check_reaction_ts: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Milestone {
    Opened,
    Merged,
}

/// Build the announcement for a milestone. `merge_index` picks the merge line and
/// is reduced modulo the line count, as the original's random pick is always in range.
/// Slack thread ids are `slack:<channel>:<thread ts>`.
pub fn announcement(
    thread_id: &str,
    milestone: Milestone,
    url: &str,
    merge_index: usize,
) -> Announcement {
    let mut parts = thread_id.split(':');
    let platform = parts.next();
    let _channel = parts.next();
    let root_ts = parts.next().filter(|ts| !ts.is_empty());
    match milestone {
        Milestone::Opened => Announcement {
            markdown: format!("Pull request opened: {url}"),
            check_reaction_ts: None,
        },
        Milestone::Merged => {
            let index = merge_index % MERGED_MESSAGE_COUNT;
            let markdown = merged_message(index, url).unwrap_or_default();
            let check_reaction_ts = match (platform, root_ts) {
                (Some("slack"), Some(ts)) => Some(ts.to_owned()),
                _ => None,
            };
            Announcement {
                markdown,
                check_reaction_ts,
            }
        }
    }
}
