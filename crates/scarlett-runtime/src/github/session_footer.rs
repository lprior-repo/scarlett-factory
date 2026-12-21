use crate::github::js::is_js_whitespace;

const MARKER: &str = "<!-- scarlett-factory-session -->";
const OPEN: &str = "<sub>[Factory session](";
const CLOSE: &str = ")</sub>";

fn footer_suffix(after_marker: &str) -> bool {
    after_marker
        .trim_matches(is_js_whitespace)
        .strip_prefix(OPEN)
        .and_then(|rest| rest.strip_suffix(CLOSE))
        .is_some_and(|url| !url.contains(|c| c == ')' || is_js_whitespace(c)))
}

#[must_use]
pub fn with_session_footer(body: &str, session_url: &str) -> String {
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
