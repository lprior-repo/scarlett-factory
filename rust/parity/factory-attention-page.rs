//! Cross-provider pagination for the Factory attention inbox.

use std::ops::ControlFlow;

#[cfg(test)]
use super::factory_attention_cursor::iso_millis;
use super::factory_attention_cursor::{AttentionKind, Position, encode_attention_cursor};

/// One provider entry: the time that orders it, where a cursor after it resumes, and the item.
#[cfg_attr(test, derive(serde::Deserialize))]
pub(super) struct AttentionEntry<T> {
    #[cfg_attr(test, serde(rename = "occurredMs"))]
    pub(super) occurred_ms: i64,
    pub(super) resume: Option<Position>,
    pub(super) item: T,
}

/// One provider's page. `incoming` is the cursor this request resumed from for this kind, and
/// `None` reads the kind from its start. `continuation` is the provider's own next cursor.
pub(super) struct AttentionPage<'a, T> {
    pub(super) kind: AttentionKind,
    pub(super) incoming: Option<&'a Position>,
    pub(super) entries: &'a [AttentionEntry<T>],
    pub(super) has_more: bool,
    pub(super) continuation: Option<&'a Position>,
}

pub(super) struct AttentionMerge<'a, T> {
    pub(super) items: Vec<&'a T>,
    /// Present exactly when some kind has more entries, as the original's `hasMore`.
    pub(super) next_cursor: Option<String>,
}

/// `mergeAttentionPages`: the newest `limit` entries across pages. Ties go to the earlier page.
/// Each kind's next cursor is its last consumed entry's resume position, and a kind consumed to
/// the end inherits the provider's continuation. Callers pass each kind at most once.
pub(super) fn merge_attention_pages<'a, T>(
    pages: &[AttentionPage<'a, T>],
    limit: usize,
) -> AttentionMerge<'a, T> {
    let consumed = [0; AttentionKind::ALL.len()];
    let items = Vec::with_capacity(limit.min(pages.iter().map(|page| page.entries.len()).sum()));
    let merged = (0..limit).try_fold((consumed, items), |(mut consumed, mut items), _| {
        let best = pages
            .iter()
            .filter_map(|page| {
                let slot = page.kind.slot();
                Some((slot, page.entries.get(consumed[slot])?))
            })
            .reduce(|first, second| {
                if second.1.occurred_ms > first.1.occurred_ms {
                    second
                } else {
                    first
                }
            });
        let Some((slot, entry)) = best else {
            return ControlFlow::Break((consumed, items));
        };
        consumed[slot] += 1;
        items.push(&entry.item);
        ControlFlow::Continue((consumed, items))
    });
    let (consumed, items) = match merged {
        ControlFlow::Continue(all) | ControlFlow::Break(all) => all,
    };
    let cursors: Vec<_> = pages
        .iter()
        .filter_map(|page| next_position(page, consumed[page.kind.slot()]))
        .collect();
    let next_cursor = (!cursors.is_empty()).then(|| encode_attention_cursor(&cursors));
    AttentionMerge { items, next_cursor }
}

fn next_position<'a, T>(
    page: &AttentionPage<'a, T>,
    used: usize,
) -> Option<(AttentionKind, Option<&'a Position>)> {
    if used < page.entries.len() {
        let resume = used
            .checked_sub(1)
            .and_then(|index| page.entries.get(index))
            .map_or(page.incoming, |entry| entry.resume.as_ref());
        return Some((page.kind, resume));
    }
    page.has_more.then(|| {
        let continuation = page
            .continuation
            .or_else(|| page.entries.last().and_then(|entry| entry.resume.as_ref()))
            .or(page.incoming);
        (page.kind, continuation)
    })
}

#[cfg(test)]
mod tests {
    use super::super::factory_attention_cursor::{
        DATE_LIMIT_MS, InvalidAttentionCursor, parse_attention_cursor,
    };
    use super::super::factory_decision_query::decode_base64url;
    use super::*;
    use base64::{Engine, engine::general_purpose};
    use serde_json::Value;
    use serde_json::json;

    /// Recorded outputs of the shipped functions, replayed against this port.
    const RECORDED: &str = include_str!("attention-page-inputs.jsonl");

    #[derive(serde::Deserialize)]
    struct Recorded<'a> {
        name: &'a str,
        #[serde(flatten)]
        input: Input,
        expect: Value,
    }

    #[derive(serde::Deserialize)]
    #[serde(tag = "op", rename_all = "lowercase")]
    enum Input {
        Encode {
            cursors: Vec<(AttentionKind, Option<Position>)>,
        },
        Parse {
            before: Option<String>,
        },
        Merge {
            pages: Vec<RecordedPage>,
            limit: usize,
        },
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RecordedPage {
        kind: AttentionKind,
        incoming: Option<Position>,
        entries: Vec<AttentionEntry<String>>,
        has_more: bool,
        continuation: Option<Position>,
    }

    fn position_value(position: Option<&Position>) -> Value {
        position.map_or(
            Value::Null,
            |position| json!({"occurredMs": position.millis(), "id": position.id()}),
        )
    }

    #[test]
    fn encoder_writes_null_for_active_kinds_and_iso_for_positions()
    -> Result<(), Box<dyn std::error::Error>> {
        let resume = Position::new(
            1_767_607_200_000,
            "77000000-0000-4000-8000-000000000013".into(),
        )
        .ok_or("test timestamp out of range")?;
        let encoded = encode_attention_cursor(&[
            (AttentionKind::AgentWaiting, None),
            (AttentionKind::AutomationFailed, Some(&resume)),
        ]);
        assert_eq!(
            decode_base64url(&encoded).as_deref(),
            Some(br#"{"agent-waiting":null,"automation-failed":["2026-01-05T10:00:00.000Z","77000000-0000-4000-8000-000000000013"]}"#.as_slice())
        );
        Ok(())
    }

    #[test]
    fn iso_boundaries_match_date_to_iso_string() {
        assert_eq!(iso_millis(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_millis(-1), "1969-12-31T23:59:59.999Z");
        assert_eq!(iso_millis(DATE_LIMIT_MS), "+275760-09-13T00:00:00.000Z");
        assert_eq!(iso_millis(-DATE_LIMIT_MS), "-271821-04-20T00:00:00.000Z");
    }

    #[test]
    fn positions_beyond_date_range_are_unrepresentable() {
        assert!(Position::new(DATE_LIMIT_MS, "x".into()).is_some());
        assert!(Position::new(DATE_LIMIT_MS + 1, "x".into()).is_none());
        assert!(Position::new(-DATE_LIMIT_MS - 1, "x".into()).is_none());
    }

    #[test]
    fn legacy_array_cursor_resumes_only_automation_failed() -> Result<(), &'static str> {
        let legacy = general_purpose::URL_SAFE_NO_PAD
            .encode(r#"["2026-01-04T10:00:00.000Z","77000000-0000-4000-8000-000000000013"]"#);
        let cursor = parse_attention_cursor(Some(&legacy))
            .map_err(|_| "legacy cursor must be valid")?
            .ok_or("legacy cursor must be present")?;
        assert!(cursor.contains(AttentionKind::AutomationFailed));
        assert!(!cursor.contains(AttentionKind::AutomationProposed));
        assert!(!cursor.contains(AttentionKind::AgentWaiting));
        assert_eq!(
            cursor
                .incoming(AttentionKind::AutomationFailed)
                .map(Position::millis),
            Some(1_767_520_800_000)
        );
        Ok(())
    }

    #[test]
    fn missing_and_empty_cursors_are_absent_and_null_is_active() -> Result<(), &'static str> {
        assert!(matches!(parse_attention_cursor(None), Ok(None)));
        assert!(matches!(parse_attention_cursor(Some("")), Ok(None)));
        let null_kind = general_purpose::URL_SAFE_NO_PAD.encode(r#"{"agent-waiting":null}"#);
        let cursor = parse_attention_cursor(Some(&null_kind))
            .map_err(|_| "null kind cursor must be valid")?
            .ok_or("null kind cursor must be present")?;
        assert!(cursor.contains(AttentionKind::AgentWaiting));
        assert!(cursor.incoming(AttentionKind::AgentWaiting).is_none());
        Ok(())
    }

    #[test]
    fn recorded_original_outputs_match() -> Result<(), serde_json::Error> {
        RECORDED.lines().try_for_each(|line| {
            let case: Recorded<'_> = serde_json::from_str(line)?;
            let actual = match case.input {
                Input::Encode { cursors } => {
                    let refs: Vec<_> = cursors
                        .iter()
                        .map(|(kind, position)| (*kind, position.as_ref()))
                        .collect();
                    json!({"encoded": encode_attention_cursor(&refs)})
                }
                Input::Parse { before } => parse_case(before.as_deref()),
                Input::Merge { pages, limit } => merge_case(&pages, limit),
            };
            assert_eq!(actual, case.expect, "{}", case.name);
            Ok(())
        })
    }

    fn parse_case(before: Option<&str>) -> Value {
        match parse_attention_cursor(before) {
            Err(InvalidAttentionCursor) => json!({"ok": false}),
            Ok(None) => json!({"ok": true, "absent": true}),
            Ok(Some(cursor)) => {
                let cursors: Vec<Value> = AttentionKind::ALL
                    .into_iter()
                    .filter(|kind| cursor.contains(*kind))
                    .map(|kind| json!([kind.wire(), position_value(cursor.incoming(kind))]))
                    .collect();
                json!({"ok": true, "cursors": cursors})
            }
        }
    }

    fn merge_case(recorded: &[RecordedPage], limit: usize) -> Value {
        let pages: Vec<_> = recorded
            .iter()
            .map(|page| AttentionPage {
                kind: page.kind,
                incoming: page.incoming.as_ref(),
                entries: &page.entries,
                has_more: page.has_more,
                continuation: page.continuation.as_ref(),
            })
            .collect();
        let merged = merge_attention_pages(&pages, limit);
        let mut out = json!({
            "items": merged.items,
            "hasMore": merged.next_cursor.is_some(),
        });
        if let Some(next) = merged.next_cursor {
            out["nextCursor"] = json!(next);
        }
        out
    }
}
