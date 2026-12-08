//! Pure card-state transitions shared by every work-item write path. Each function mirrors one
//! lab helper in node_modules/@mastra/factory/dist/storage/domains/work-items/base.js, so the
//! patch route, the create route and run-start preparation stamp and merge cards one way.

use serde_json::{Map, Value, json};

/// base.js:303 `applyStageTransition`: stamp the open entry of each exited stage, then push an
/// entry for each entered stage. `None` when the stored history is not an array of objects.
pub(super) fn apply_stage_transition(
    mut history: Value,
    old_stages: &[Value],
    new_stages: &[Value],
    by: &str,
    now: &str,
) -> Option<Value> {
    let entries = history.as_array_mut()?;
    for stage in old_stages {
        if new_stages.contains(stage) {
            continue;
        }
        if let Some(entry) = entries
            .iter_mut()
            .rev()
            .find(|entry| entry["stage"] == *stage && entry.get("exitedAt").is_none())
        {
            let open = entry.as_object_mut()?;
            open.insert("exitedAt".into(), json!(now));
            open.insert("exitedBy".into(), json!(by));
        }
    }
    for stage in new_stages {
        if !old_stages.contains(stage) {
            entries.push(json!({"stage": stage, "enteredAt": now, "by": by}));
        }
    }
    Some(history)
}

/// base.js:303 with no prior stages: the history a card is created with (`prepareRunStart`
/// passes `create.stages` as the entered set).
pub(super) fn initial_stage_history(stages: &[Value], by: &str, now: &str) -> Value {
    Value::Array(
        stages
            .iter()
            .map(|stage| json!({"stage": stage, "enteredAt": now, "by": by}))
            .collect(),
    )
}

/// A JS spread that throws, or yields a key or value PG `jsonb` cannot store.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SpreadError {
    /// base.js:324 `Object.entries(null)` throws.
    NullSessions,
    /// A non-BMP character spreads into lone surrogates, which `jsonb` rejects.
    LoneSurrogate,
}

/// JS `{...value}` as own entries: object fields, array indices, UTF-16 units of a string.
/// Other primitives spread to nothing.
fn spread_entries(value: &Value) -> Result<Vec<(String, Value)>, SpreadError> {
    Ok(match value {
        Value::Object(fields) => fields.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| (index.to_string(), item.clone()))
            .collect(),
        Value::String(text) => {
            if text.chars().any(|c| u32::from(c) > 0xFFFF) {
                return Err(SpreadError::LoneSurrogate);
            }
            text.chars()
                .enumerate()
                .map(|(index, c)| (index.to_string(), Value::String(c.to_string())))
                .collect()
        }
        _ => Vec::new(),
    })
}

/// base.js:324 `stampSessions`: `Object.fromEntries(Object.entries(sessions).map(([r, s]) =>
/// [r, {...s, startedBy}]))`.
pub(super) fn stamp_sessions(
    incoming: &Value,
    by: &str,
) -> Result<Map<String, Value>, SpreadError> {
    if incoming.is_null() {
        return Err(SpreadError::NullSessions);
    }
    let mut stamped = Map::new();
    for (role, session) in spread_entries(incoming)? {
        let mut fields: Map<String, Value> = spread_entries(&session)?.into_iter().collect();
        fields.insert("startedBy".into(), json!(by));
        stamped.insert(role, Value::Object(fields));
    }
    Ok(stamped)
}

/// base.js:330 `applyUpdate`, sessions branch: `{...current.sessions, ...stampSessions(input.sessions)}`.
pub(super) fn merge_sessions(
    current: &Value,
    incoming: &Value,
    by: &str,
) -> Result<Value, SpreadError> {
    let mut sessions: Map<String, Value> = spread_entries(current)?.into_iter().collect();
    sessions.extend(stamp_sessions(incoming, by)?);
    Ok(Value::Object(sessions))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-08T00:00:00.000Z";

    #[test]
    fn exit_stamps_only_the_open_entry_of_the_left_stage() {
        // base.js:303-322: the reverse search stops at the first open entry for an exited stage.
        let history = json!([
            {"stage": "build", "enteredAt": "t0", "by": "a", "exitedAt": "t1", "exitedBy": "a"},
            {"stage": "build", "enteredAt": "t2", "by": "b"},
        ]);
        let next =
            apply_stage_transition(history, &[json!("build")], &[json!("review")], "lewis", NOW)
                .expect("array history");
        assert_eq!(next[1]["exitedAt"], json!(NOW));
        assert_eq!(next[1]["exitedBy"], json!("lewis"));
        assert_eq!(next[0]["exitedAt"], json!("t1"));
        assert_eq!(
            next[2],
            json!({"stage": "review", "enteredAt": NOW, "by": "lewis"})
        );
        assert_eq!(next.as_array().map(Vec::len), Some(3));
    }

    #[test]
    fn stage_kept_by_both_sides_is_neither_exited_nor_reentered() {
        // base.js:307 skips stages present in newStages; :317 pushes only stages not in oldStages.
        let history = json!([{"stage": "intake", "enteredAt": "t0", "by": "a"}]);
        let next = apply_stage_transition(
            history.clone(),
            &[json!("intake")],
            &[json!("intake")],
            "lewis",
            NOW,
        )
        .expect("array history");
        assert_eq!(next, history);
    }

    #[test]
    fn initial_history_enters_every_stage_once() {
        // base.js:303 with empty old stages: one entry per new stage, in order.
        let next = initial_stage_history(&[json!("intake"), json!("build")], "lewis", NOW);
        assert_eq!(
            next,
            json!([
                {"stage": "intake", "enteredAt": NOW, "by": "lewis"},
                {"stage": "build", "enteredAt": NOW, "by": "lewis"},
            ])
        );
    }

    #[test]
    fn stamp_sessions_adds_started_by_and_keeps_fields() {
        // base.js:324-328.
        let incoming = json!({"coder": {"threadId": "t", "sessionId": "s"}});
        assert_eq!(
            stamp_sessions(&incoming, "lewis").map(Value::Object),
            Ok(json!({"coder": {"threadId": "t", "sessionId": "s", "startedBy": "lewis"}}))
        );
    }

    #[test]
    fn stamp_sessions_spreads_every_value_like_object_spread() {
        // Expected values are the output of base.js:324 run under node 24 on the same inputs.
        let cases = [
            (json!({"dev": null}), json!({"dev": {"startedBy": "lewis"}})),
            (json!({"dev": 5}), json!({"dev": {"startedBy": "lewis"}})),
            (json!({"dev": true}), json!({"dev": {"startedBy": "lewis"}})),
            (
                json!({"dev": ["x"]}),
                json!({"dev": {"0": "x", "startedBy": "lewis"}}),
            ),
            (
                json!({"dev": "ab"}),
                json!({"dev": {"0": "a", "1": "b", "startedBy": "lewis"}}),
            ),
            (
                json!({"dev": {"startedBy": "old", "x": 1}}),
                json!({"dev": {"startedBy": "lewis", "x": 1}}),
            ),
            (
                json!("ab"),
                json!({"0": {"0": "a", "startedBy": "lewis"}, "1": {"0": "b", "startedBy": "lewis"}}),
            ),
            (
                json!(["x", "y"]),
                json!({"0": {"0": "x", "startedBy": "lewis"}, "1": {"0": "y", "startedBy": "lewis"}}),
            ),
            (json!("é"), json!({"0": {"0": "é", "startedBy": "lewis"}})),
            (json!(""), json!({})),
            (json!(5), json!({})),
            (json!(true), json!({})),
            (json!({}), json!({})),
        ];
        for (incoming, expected) in cases {
            assert_eq!(
                stamp_sessions(&incoming, "lewis").map(Value::Object),
                Ok(expected),
                "incoming {incoming}"
            );
        }
    }

    #[test]
    fn stamp_sessions_rejects_null_and_lone_surrogates() {
        // base.js:324: Object.entries(null) throws.
        assert_eq!(
            stamp_sessions(&Value::Null, "lewis"),
            Err(SpreadError::NullSessions)
        );
        // A non-BMP character spreads into lone surrogates, which PG jsonb rejects.
        assert_eq!(
            stamp_sessions(&json!({"dev": "😀"}), "lewis"),
            Err(SpreadError::LoneSurrogate)
        );
        assert_eq!(
            stamp_sessions(&json!("😀"), "lewis"),
            Err(SpreadError::LoneSurrogate)
        );
    }

    #[test]
    fn merge_sessions_replaces_only_supplied_roles() {
        // base.js:330-345 sessions branch: `{...current.sessions, ...stamped}`.
        let current = json!({"coder": {"threadId": "old"}, "reviewer": {"threadId": "r"}});
        let incoming = json!({"coder": {"threadId": "new"}});
        assert_eq!(
            merge_sessions(&current, &incoming, "lewis"),
            Ok(json!({
                "coder": {"threadId": "new", "startedBy": "lewis"},
                "reviewer": {"threadId": "r"},
            }))
        );
    }

    #[test]
    fn merge_sessions_spreads_current_like_object_spread() {
        // base.js:333 spreads `current.sessions` whatever its type; expected values from node 24.
        let incoming = json!({"dev": {"x": 1}});
        let cases = [
            (Value::Null, json!({"dev": {"x": 1, "startedBy": "lewis"}})),
            (json!(5), json!({"dev": {"x": 1, "startedBy": "lewis"}})),
            (json!(true), json!({"dev": {"x": 1, "startedBy": "lewis"}})),
            (
                json!("ab"),
                json!({"0": "a", "1": "b", "dev": {"x": 1, "startedBy": "lewis"}}),
            ),
            (
                json!(["q"]),
                json!({"0": "q", "dev": {"x": 1, "startedBy": "lewis"}}),
            ),
        ];
        for (current, expected) in cases {
            assert_eq!(
                merge_sessions(&current, &incoming, "lewis"),
                Ok(expected),
                "current {current}"
            );
        }
    }

    #[test]
    fn merge_sessions_rejects_lone_surrogates_from_current() {
        assert_eq!(
            merge_sessions(&json!("😀"), &json!({}), "lewis"),
            Err(SpreadError::LoneSurrogate)
        );
    }
}
