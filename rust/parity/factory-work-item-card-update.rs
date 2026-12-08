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

/// base.js:324 `stampSessions`: every incoming session gets `startedBy`. A `null` session spreads
/// to an empty object there; any other non-object cannot be stamped and yields `None`.
pub(super) fn stamp_sessions(
    incoming: &Map<String, Value>,
    by: &str,
) -> Option<Map<String, Value>> {
    incoming
        .iter()
        .map(|(role, session)| {
            let mut stamped = match session {
                Value::Null => Map::new(),
                Value::Object(fields) => fields.clone(),
                _ => return None,
            };
            stamped.insert("startedBy".into(), json!(by));
            Some((role.clone(), Value::Object(stamped)))
        })
        .collect()
}

/// base.js:330 `applyUpdate`, sessions branch: `{...current.sessions, ...stampSessions(input.sessions)}`.
/// A `null` current map spreads to nothing there, so it starts empty here.
pub(super) fn merge_sessions(
    current: &Value,
    incoming: &Map<String, Value>,
    by: &str,
) -> Option<Value> {
    let mut sessions = match current {
        Value::Null => Map::new(),
        Value::Object(fields) => fields.clone(),
        _ => return None,
    };
    sessions.extend(stamp_sessions(incoming, by)?);
    Some(Value::Object(sessions))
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
        let stamped = stamp_sessions(incoming.as_object().expect("object"), "lewis")
            .expect("object sessions");
        assert_eq!(
            Value::Object(stamped),
            json!({"coder": {"threadId": "t", "sessionId": "s", "startedBy": "lewis"}})
        );
    }

    #[test]
    fn stamp_sessions_spreads_null_and_rejects_other_scalars() {
        // base.js:324: `{...null, startedBy}` is `{startedBy}`; `{...'x'}` cannot be stamped here.
        let null_session = json!({"coder": null});
        let stamped = stamp_sessions(null_session.as_object().expect("object"), "lewis")
            .expect("null spreads");
        assert_eq!(
            Value::Object(stamped),
            json!({"coder": {"startedBy": "lewis"}})
        );
        let scalar = json!({"coder": "s"});
        assert!(stamp_sessions(scalar.as_object().expect("object"), "lewis").is_none());
    }

    #[test]
    fn merge_sessions_replaces_only_supplied_roles() {
        // base.js:330-345 sessions branch: `{...current.sessions, ...stamped}`.
        let current = json!({"coder": {"threadId": "old"}, "reviewer": {"threadId": "r"}});
        let incoming = json!({"coder": {"threadId": "new"}});
        let merged = merge_sessions(&current, incoming.as_object().expect("object"), "lewis")
            .expect("object current");
        assert_eq!(
            merged,
            json!({
                "coder": {"threadId": "new", "startedBy": "lewis"},
                "reviewer": {"threadId": "r"},
            })
        );
    }

    #[test]
    fn merge_sessions_treats_null_current_as_empty() {
        // base.js:333-345 spreads `current.sessions` even when null.
        let incoming = json!({"coder": {"threadId": "t"}});
        let merged = merge_sessions(&Value::Null, incoming.as_object().expect("object"), "lewis")
            .expect("null current");
        assert_eq!(
            merged,
            json!({"coder": {"threadId": "t", "startedBy": "lewis"}})
        );
    }
}
