//! GitHub triage handoff footer from Factory's `session-subscriptions.js`.

use crate::js::is_js_whitespace;

const MARKER: &str = "<!-- mastra-factory-session -->";
const OPEN: &str = "<sub>[Factory session](";
const CLOSE: &str = ")</sub>";

fn footer_suffix(after_marker: &str) -> bool {
    after_marker
        .trim_matches(is_js_whitespace)
        .strip_prefix(OPEN)
        .and_then(|rest| rest.strip_suffix(CLOSE))
        .is_some_and(|url| !url.contains(|c| c == ')' || is_js_whitespace(c)))
}

/// Replace a valid trailing Factory session footer. An empty URL removes it.
#[must_use]
pub fn with_session_footer(body: &str, session_url: &str) -> String {
    // A valid footer cannot contain another marker: the URL excludes whitespace.
    let content = body
        .rsplit_once(MARKER)
        .filter(|(_, after)| footer_suffix(after))
        .map_or(body, |(before, _)| before)
        .trim_end_matches(is_js_whitespace);
    if session_url.is_empty() {
        return content.to_owned();
    }
    format!("{content}\n\n{MARKER}\n{OPEN}{session_url}{CLOSE}\n")
}
