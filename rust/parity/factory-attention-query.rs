//! Query validation for the Factory attention list. Project resolution happens first.

use super::factory_attention_cursor::{AttentionCursor, AttentionKind, parse_attention_cursor};
use super::factory_decision_query::bounded_limit;
use super::factory_js_text::is_whitespace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum View {
    Open,
    Unread,
    Archived,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InvalidQuery {
    View,
    Kind,
    Cursor,
}

impl InvalidQuery {
    pub(super) fn code(self) -> &'static str {
        match self {
            Self::View => "invalid_attention_view",
            Self::Kind => "invalid_attention_kind",
            Self::Cursor => "invalid_cursor",
        }
    }
}

pub(super) struct AttentionQuery {
    pub(super) view: View,
    pub(super) before: Option<AttentionCursor>,
    pub(super) limit: usize,
    pub(super) search: Vec<u16>,
    kinds: Option<[bool; AttentionKind::ALL.len()]>,
}

impl AttentionQuery {
    pub(super) fn parse(query: &[u8]) -> Result<Self, InvalidQuery> {
        let pairs = form_urlencoded::parse(query);
        let first = |key| {
            let mut fields = pairs;
            fields.find_map(|(name, value)| (name == key).then_some(value))
        };
        let view = match first("view").as_deref() {
            None | Some("open") => View::Open,
            Some("unread") => View::Unread,
            Some("archived") => View::Archived,
            Some(_) => return Err(InvalidQuery::View),
        };
        let kinds =
            pairs
                .filter(|(key, _)| key == "kind")
                .try_fold(None, |present, (_, value)| {
                    let kind = AttentionKind::from_wire(&value).ok_or(InvalidQuery::Kind)?;
                    let mut present =
                        present.map_or([false; AttentionKind::ALL.len()], |bits| bits);
                    present[kind as usize] = true;
                    Ok(Some(present))
                })?;
        let before =
            parse_attention_cursor(first("before").as_deref()).map_err(|_| InvalidQuery::Cursor)?;
        let limit = bounded_limit(first("limit").as_deref().map_or("", |value| value)) as usize;
        let search = first("search").map_or_else(Vec::new, |value| {
            value
                .trim_matches(is_whitespace)
                .to_lowercase()
                .encode_utf16()
                .take(200)
                .collect()
        });
        Ok(Self {
            view,
            before,
            limit,
            search,
            kinds,
        })
    }

    pub(super) fn includes(&self, kind: AttentionKind) -> bool {
        self.kinds.is_none_or(|kinds| kinds[kind as usize])
            && self
                .before
                .as_ref()
                .is_none_or(|cursor| cursor.contains(kind))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_the_first_invalid_field_in_schema_order() {
        let cases = [
            ("before=!&kind=&view=bad", "invalid_attention_view"),
            ("before=!&kind=", "invalid_attention_kind"),
            ("before=!&kind=agent-waiting", "invalid_cursor"),
        ];
        cases.into_iter().for_each(|(query, expected)| {
            assert_eq!(
                AttentionQuery::parse(query.as_bytes())
                    .err()
                    .map(InvalidQuery::code),
                Some(expected)
            );
        });
    }

    #[test]
    fn filters_repeated_kinds_against_the_cursor_and_truncates_utf16() -> Result<(), InvalidQuery> {
        let mut query = form_urlencoded::Serializer::new(String::new());
        let search = format!("\u{feff}{}😀 ", "A".repeat(199));
        query
            .append_pair("kind", "agent-waiting")
            .append_pair("kind", "automation-failed")
            .append_pair("kind", "agent-waiting")
            .append_pair("before", "eyJhZ2VudC13YWl0aW5nIjpudWxsfQ")
            .append_pair("view", "archived")
            .append_pair("limit", "1.5")
            .append_pair("search", &search);
        let actual = AttentionQuery::parse(query.finish().as_bytes())?;
        assert!(actual.includes(AttentionKind::AgentWaiting));
        assert!(!actual.includes(AttentionKind::AutomationProposed));
        assert!(!actual.includes(AttentionKind::AutomationFailed));
        assert_eq!(actual.view, View::Archived);
        assert_eq!(actual.limit, 1);
        assert_eq!(actual.search.len(), 200);
        assert!(
            actual
                .search
                .iter()
                .take(199)
                .all(|&unit| unit == u16::from(b'a'))
        );
        assert_eq!(actual.search.last(), Some(&0xd83d));
        Ok(())
    }
}
