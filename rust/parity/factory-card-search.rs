//! Typed card search for `unstartedCards` (no `closing` pull requests): the vendor's
//! `searchTerms` (`work-items/search-terms.js`), `searchableCard` and `matchesSearch`, with
//! `cardSearch` (`work-items/card-search.js`), `workItemNumber` (`work-items/card-number.js`),
//! `sourceKeyFromReference` and `normalizedUrl` (`work-items/card-reference.js`).
//!
//! The query is prepared once in `CardSearch::new`. `matches` reads the unversioned projected card
//! body (`factory-work-item-wire.rs` field locations) by reference and never copies it; no term
//! means no card is read.
//!
//! JavaScript semantics kept exact:
//! - `\s`, `trim` and `split` use the ECMAScript whitespace and line terminator set.
//! - `.` in `/[?#].*$/` does not cross a line terminator, so a query cut only applies when no line
//!   terminator follows the `?` or `#`.
//! - Lowercasing is Unicode full lowercasing, as `String.prototype.toLowerCase`.
//! - Numbers render with the JavaScript `Number` string form, as `#${number}` does.

use super::factory_js_text::is_whitespace;
use serde_json::Value;

fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn is_js_alphanumeric(byte: u8) -> bool {
    matches!(byte, b'0'..=b'9' | b'a'..=b'z')
}

/// The leading run of ASCII digits (`\d+` without its tail check).
fn leading_digits(text: &str) -> &str {
    &text[..text.bytes().take_while(u8::is_ascii_digit).count()]
}

/// `(?:[/?#]|$)`: the text ends, or a path, query or anchor begins.
fn ends_segment(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(['/', '?', '#'])
}

/// `normalizedUrl`: trim, drop from the first `?` or `#` that no line terminator follows, drop
/// trailing slashes, lowercase.
fn normalized_url(url: &str) -> String {
    let trimmed = url.trim_matches(is_whitespace);
    let from = trimmed
        .char_indices()
        .rev()
        .find(|&(_, c)| is_line_terminator(c))
        .map_or(0, |(at, c)| at + c.len_utf8());
    let cut = trimmed[from..]
        .find(['?', '#'])
        .map_or(trimmed.len(), |at| from + at);
    trimmed[..cut].trim_end_matches('/').to_lowercase()
}

/// `inner` is `outer` or a page under it: `…/pull/3/files` under `…/pull/3`, never `…/pull/30`.
fn is_at_or_under(inner: &str, outer: &str) -> bool {
    inner == outer
        || inner
            .strip_prefix(outer)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The text after `scheme://host/` of an `http(s)` link, or None when the link has no host or path.
fn after_host(link: &str) -> Option<&str> {
    let rest = link
        .strip_prefix("https://")
        .or_else(|| link.strip_prefix("http://"))?;
    let slash = rest.find('/')?;
    (slash > 0).then(|| &rest[slash + 1..])
}

/// `^https?:\/\/[^/\s]+\/(.+?)<marker>(\d+)(?:[/?#]|$)` over `body`, the text after the host's
/// slash: the shortest non-empty group followed by a marker and a number.
fn gitlab_reference<'a>(body: &'a str, markers: &[&str]) -> Option<(&'a str, &'a str)> {
    for (at, _) in body.char_indices().skip(1) {
        let Some(marker) = markers
            .iter()
            .find(|marker| body[at..].starts_with(**marker))
        else {
            continue;
        };
        let tail = &body[at + marker.len()..];
        let digits = leading_digits(tail);
        if !digits.is_empty() && ends_segment(&tail[digits.len()..]) {
            return Some((&body[..at], digits));
        }
    }
    None
}

/// `^https?:\/\/[^/\s]+\/([^/\s]+\/[^/\s]+)\/(?:issues|pull)\/(\d+)(?:[/?#]|$)`.
fn github_reference(body: &str) -> Option<String> {
    let mut parts = body.splitn(4, '/');
    let (owner, repo, kind, rest) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    if owner.is_empty() || repo.is_empty() || !matches!(kind, "issues" | "pull") {
        return None;
    }
    let digits = leading_digits(rest);
    (!digits.is_empty() && ends_segment(&rest[digits.len()..]))
        .then(|| format!("{owner}/{repo}#{digits}"))
}

/// `[a-z][a-z0-9]*-\d+` followed by `(?:[/?#]|$)`, returning the key.
fn tracker_key(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    if !bytes.first()?.is_ascii_alphabetic() {
        return None;
    }
    let letters = 1 + bytes[1..]
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric())
        .count();
    if bytes.get(letters) != Some(&b'-') {
        return None;
    }
    let digits_at = letters + 1;
    let digits = leading_digits(&text[digits_at..]);
    if digits.is_empty() {
        return None;
    }
    let end = digits_at + digits.len();
    ends_segment(&text[end..]).then(|| &text[..end])
}

/// `^https?:\/\/[^/\s]+\/(?:[^\s]*\/)?(?:issue|browse)\/(<tracker key>)(?:[/?#]|$)`. The optional
/// group is greedy, so the last `issue/` or `browse/` that begins a segment decides the key.
fn tracker_reference(body: &str) -> Option<String> {
    let segment_starts = body.match_indices('/').map(|(at, _)| at + 1);
    segment_starts
        .rev()
        .chain(std::iter::once(0))
        .find_map(|at| {
            let rest = &body[at..];
            let key_text = rest
                .strip_prefix("issue/")
                .or_else(|| rest.strip_prefix("browse/"))?;
            tracker_key(key_text).map(str::to_owned)
        })
}

/// `sourceKeyFromReference` for a `http(s)` link: the key of the issue or pull request it names.
/// Shorthand and bare tracker identifiers never reach here: every link term starts with a scheme.
fn source_key(link: &str) -> Option<String> {
    let body = after_host(link)?;
    if let Some((group, number)) = gitlab_reference(body, &["/-/merge_requests/"]) {
        return Some(format!("{group}!{number}"));
    }
    if let Some((group, number)) = gitlab_reference(body, &["/-/issues/", "/-/work_items/"]) {
        return Some(format!("{group}#{number}"));
    }
    github_reference(body).or_else(|| tracker_reference(body))
}

/// `CARD_LINK`: `/factories/<project>/cards/<card id>` with a UUID, nothing else after it but a
/// path, query or anchor.
fn card_id(link: &str) -> Option<&str> {
    let rest = after_host(link)?.strip_prefix("factories/")?;
    let slash = rest.find('/')?;
    let project = &rest[..slash];
    if project.is_empty() || project.contains(['?', '#']) {
        return None;
    }
    let after = rest[slash + 1..].strip_prefix("cards/")?;
    let uuid = after.get(..36)?;
    (is_uuid(uuid) && ends_segment(&after[36..])).then_some(uuid)
}

fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// `^(?:[a-z0-9-]+\.)+[a-z]{2,}\/`: a bare link, the host and path written without a scheme.
fn is_bare_link(word: &str) -> bool {
    let Some(slash) = word.find('/') else {
        return false;
    };
    let Some((hosts, tld)) = word[..slash].rsplit_once('.') else {
        return false;
    };
    hosts.split('.').all(|label| {
        !label.is_empty()
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }) && tld.len() >= 2
        && tld.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// `^(?:[\w.-]+(?:\/[\w.-]+)+)?[#!]\d+$`: `#12`, `owner/repo#12`, `group/project!7`.
fn is_numbered_reference(word: &str) -> bool {
    let Some(at) = word.find(['#', '!']) else {
        return false;
    };
    let (prefix, digits) = (&word[..at], &word[at + 1..]);
    let segment_ok = |segment: &str| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    };
    !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && (prefix.is_empty() || (prefix.contains('/') && prefix.split('/').all(segment_ok)))
}

/// `#12` in `#12 ` or `#12.`, not `#123`: a word of the vendor's `searchTerm` kind `reference`.
fn has_whole(text: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(found) = text[from..].find(word) {
        let end = from + found + word.len();
        if end == text.len() || !is_js_alphanumeric(text.as_bytes()[end]) {
            return true;
        }
        from += found + 1;
        while !text.is_char_boundary(from) {
            from += 1;
        }
    }
    false
}

/// What one query word asks of a card.
enum Kind {
    /// Any word: the card's id or branch equals it, or its searchable text contains it.
    Word,
    /// `#12`, `owner/repo#12`, `group/project!7`: the card's text names it as a whole number.
    Reference,
    /// A Factory card's page: the card id, or the text.
    Card { id: String },
    /// A pasted link or shorthand: its source key, a link at or under it, or the text.
    Link {
        url: String,
        source_key: Option<String>,
    },
}

struct Term {
    word: String,
    kind: Kind,
}

impl Term {
    /// `searchTerm`: `word` is already lowercased.
    fn new(word: &str) -> Self {
        let link = if word.starts_with("http://") || word.starts_with("https://") {
            Some(word.to_owned())
        } else if is_bare_link(word) {
            Some(format!("https://{word}"))
        } else {
            None
        };
        let kind = match link {
            None if is_numbered_reference(word) => Kind::Reference,
            None => Kind::Word,
            Some(link) => match card_id(&link) {
                Some(id) => Kind::Card { id: id.to_owned() },
                None => Kind::Link {
                    url: normalized_url(&link),
                    source_key: source_key(&link).map(|key| key.to_lowercase()),
                },
            },
        };
        Self {
            word: word.to_owned(),
            kind,
        }
    }
}

/// A prepared search: the lowercased query words as terms, parsed once.
pub(super) struct CardSearch {
    terms: Vec<Term>,
}

impl CardSearch {
    /// `searchWords` then `searchTerm` for each word. An empty query keeps every card.
    pub(super) fn new(query: &str) -> Self {
        let lowered = query.to_lowercase();
        let terms = lowered
            .split(is_whitespace)
            .filter(|word| !word.is_empty())
            .map(Term::new)
            .collect();
        Self { terms }
    }

    /// Whether the card answers every term. `card` is the projected card body, read in place.
    pub(super) fn matches(&self, card: &Value) -> bool {
        self.matches_with_closing_sources(card, &[])
    }

    pub(super) fn matches_with_closing_sources(&self, card: &Value, closing: &[&Value]) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        let searchable = Searchable::of(card, closing);
        self.terms.iter().all(|term| searchable.matches_term(term))
    }
}

/// `searchableCard` for one card: lowercased and normalized once per search, never per term.
struct Searchable {
    /// Title, `#number`, source id and every source key, joined by single spaces.
    text: String,
    /// Card id, session branches, and source head branches.
    ids: Vec<String>,
    source_keys: Vec<String>,
    /// Card and source URLs, normalized.
    links: Vec<String>,
}

/// Non-empty strings, lowercased; anything else is absent, as `lowercased` filters it.
fn lowered<'a>(values: impl IntoIterator<Item = Option<&'a str>>) -> Vec<String> {
    values
        .into_iter()
        .flatten()
        .filter(|value| !value.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// `cardSearch` → `workItemNumber`: the first non-null of the work item's number facts, then the
/// card's own `cardNumber`. Only a JSON number counts.
fn work_number(card: &Value) -> Option<f64> {
    let facts = card.get("workItem").and_then(|work| work.get("metadata"));
    [
        facts.and_then(|facts| facts.get("number")),
        facts.and_then(|facts| facts.get("githubIssueNumber")),
        facts.and_then(|facts| facts.get("githubPullRequestNumber")),
        card.get("metadata")
            .and_then(|metadata| metadata.get("cardNumber")),
    ]
    .into_iter()
    .flatten()
    .find(|value| !value.is_null())
    .and_then(Value::as_f64)
}

impl Searchable {
    fn of(card: &Value, closing: &[&Value]) -> Self {
        let work = card.get("workItem");
        let external = card.get("externalSource");
        let sources = work
            .and_then(|work| work.get("sources"))
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let sources = sources.iter().chain(closing.iter().copied());
        let source_field = |field: &'static str| {
            sources
                .clone()
                .map(move |source| source.get(field).and_then(Value::as_str))
        };
        let work_string = |field: &'static str| {
            work.and_then(|work| work.get(field))
                .and_then(Value::as_str)
        };
        let external_string = |field: &'static str| {
            external
                .and_then(|external| external.get(field))
                .and_then(Value::as_str)
        };

        let number = work_number(card).map(|number| {
            let mut buffer = ryu_js::Buffer::new();
            format!("#{}", buffer.format_finite(number))
        });
        let head = lowered([
            card.get("title").and_then(Value::as_str),
            number.as_deref(),
            external_string("externalId"),
        ]);
        let source_keys = lowered(std::iter::once(work_string("key")).chain(source_field("key")));
        let mut text = String::new();
        for part in head.iter().chain(&source_keys) {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(part);
        }

        let branches = card
            .get("sessions")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|sessions| sessions.values())
            .map(|session| session.get("branch").and_then(Value::as_str));
        let head_branches = sources.clone().map(|source| {
            source
                .get("metadata")
                .and_then(|metadata| metadata.get("headBranch"))
                .and_then(Value::as_str)
        });
        let ids = lowered(
            std::iter::once(card.get("id").and_then(Value::as_str))
                .chain(branches)
                .chain(head_branches),
        );

        let links = [external_string("url"), work_string("url")]
            .into_iter()
            .chain(source_field("url"))
            .flatten()
            .filter(|url| !url.is_empty())
            .map(normalized_url)
            .collect();

        Self {
            text,
            ids,
            source_keys,
            links,
        }
    }

    /// `matchesTerm`.
    fn matches_term(&self, term: &Term) -> bool {
        let word = term.word.as_str();
        if self.ids.iter().any(|id| id.as_str() == word) {
            return true;
        }
        match &term.kind {
            Kind::Word => self.text.contains(word),
            Kind::Reference => has_whole(&self.text, word),
            Kind::Card { id } => {
                self.text.contains(word) || self.ids.iter().any(|known| known == id)
            }
            Kind::Link { url, source_key } => {
                self.text.contains(word)
                    || source_key
                        .as_deref()
                        .is_some_and(|key| self.source_keys.iter().any(|known| known == key))
                    || self
                        .links
                        .iter()
                        .any(|link| is_at_or_under(url, link) || is_at_or_under(link, url))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CARD_ID: &str = "3f2c1a0e-1111-4222-8333-444455556666";

    fn card() -> Value {
        json!({
            "id": CARD_ID,
            "title": "Fix Login",
            "externalSource": {
                "externalId": "acme/app#123",
                "url": "https://github.com/acme/app/pull/123"
            },
            "sessions": {"s1": {"branch": "Feature/Login"}},
            "workItem": {
                "key": "acme/app#123",
                "url": "https://github.com/acme/app/pull/123",
                "metadata": {"number": 123},
                "sources": [{
                    "key": "acme/app#123",
                    "url": "https://github.com/acme/app/pull/123",
                    "metadata": {"headBranch": "feature/login"}
                }]
            },
            "metadata": {}
        })
    }

    fn hits(query: &str, card: &Value) -> bool {
        CardSearch::new(query).matches(card)
    }

    #[test]
    fn empty_query_keeps_every_card_without_reading_it() {
        assert!(hits("  \u{a0} ", &Value::Null));
    }

    #[test]
    fn words_match_title_and_branch_case_insensitively() {
        assert!(hits("LOGIN", &card()));
        assert!(hits("feature/login", &card()));
        assert!(!hits("logout", &card()));
    }

    #[test]
    fn number_reference_matches_whole_numbers_only() {
        assert!(hits("#123", &card()));
        assert!(!hits("#12", &card()));
        assert!(hits("acme/app#123", &card()));
        assert!(!hits("acme/app#12", &card()));
    }

    #[test]
    fn number_precedence_reads_provider_then_card_number() {
        let card = json!({
            "id": CARD_ID,
            "title": "Filed by hand",
            "workItem": {"metadata": {"githubIssueNumber": 9}, "sources": []},
            "metadata": {"cardNumber": 5}
        });
        assert!(hits("#9", &card));
        assert!(!hits("#5", &card));
    }

    #[test]
    fn github_links_match_the_source_key_with_any_suffix() {
        assert!(hits("https://github.com/acme/app/pull/123/files", &card()));
        assert!(hits("github.com/acme/app/pull/123#discussion", &card()));
        assert!(!hits("https://github.com/acme/app/pull/12", &card()));
        assert!(!hits("https://github.com/acme/app/pull/1234", &card()));
    }

    #[test]
    fn source_key_patterns_follow_each_provider() {
        let key = |link: &str| source_key(link);
        assert_eq!(
            key("https://github.com/a/b/issues/3?x=1").as_deref(),
            Some("a/b#3")
        );
        assert_eq!(
            key("https://github.com/a/b/pull/3/files").as_deref(),
            Some("a/b#3")
        );
        assert_eq!(key("https://github.com/a/b/pulls/3"), None);
        assert_eq!(
            key("https://gitlab.com/group/sub/project/-/merge_requests/7?tab=x").as_deref(),
            Some("group/sub/project!7")
        );
        assert_eq!(
            key("https://gitlab.com/group/project/-/work_items/4").as_deref(),
            Some("group/project#4")
        );
        assert_eq!(
            key("https://linear.app/acme/issue/eng-42/fix-login").as_deref(),
            Some("eng-42")
        );
        assert_eq!(
            key("https://acme.atlassian.net/browse/OPS-3").as_deref(),
            Some("OPS-3")
        );
        assert_eq!(key("https://example.com/issue/abc").as_deref(), None);
    }

    #[test]
    fn card_link_by_uuid_matches_the_card_only_with_an_exact_id() {
        let page = format!("https://app.example/factories/proj/cards/{CARD_ID}/files");
        assert!(hits(&page, &card()));
        let longer = format!("https://app.example/factories/proj/cards/{CARD_ID}0");
        assert!(!hits(&longer, &card()));
    }

    #[test]
    fn query_words_split_on_ecmascript_whitespace_only() {
        assert!(hits("login\u{a0}acme", &card()));
        assert!(hits("login\u{feff}#123", &card()));
        assert!(!hits("log\u{85}in", &card()));
    }

    #[test]
    fn unicode_case_lowercases_both_sides() {
        let card = json!({"id": CARD_ID, "title": "ÉCOLE Ouverte", "workItem": {"sources": []}});
        assert!(hits("école", &card));
        assert!(hits("ÉCOLE", &card));
    }

    #[test]
    fn attached_source_is_searchable_by_key_url_and_branch() {
        let card = json!({
            "id": CARD_ID,
            "title": "Origin",
            "externalSource": {"externalId": "acme/app#1"},
            "workItem": {
                "key": "acme/app#1",
                "sources": [
                    {"key": "acme/app#1", "url": "https://github.com/acme/app/issues/1"},
                    {
                        "key": "acme/app#77",
                        "url": "https://github.com/acme/app/issues/77",
                        "metadata": {"headBranch": "hotfix/x"},
                        "role": "attached"
                    }
                ]
            }
        });
        assert!(hits("acme/app#77", &card));
        assert!(hits("hotfix/x", &card));
        assert!(hits("https://github.com/acme/app/issues/77", &card));
        assert!(!hits("acme/app#7", &card));
    }
}
