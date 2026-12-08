//! Pure decision for a human stage move on a local, source-less card: no SQL, no clock reads.
//! The store supplies the locked card snapshot and the database-minted transition id and time.

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Value, json};

pub(super) struct Move<'a> {
    pub(super) org: &'a str,
    pub(super) project: &'a str,
    pub(super) actor: &'a str,
    pub(super) card: &'a str,
    pub(super) board: &'a str,
    pub(super) board_id: &'a str,
    pub(super) board_revision: i32,
    pub(super) stage: &'a str,
    pub(super) expected: i64,
    pub(super) ingress: &'a str,
    pub(super) cause: &'a str,
    pub(super) queue_stage_move: bool,
}

pub(super) struct Card {
    pub(super) id: String,
    pub(super) stages: Value,
    pub(super) stage_history: Vec<Value>,
    pub(super) revision: i32,
    pub(super) armed: bool,
}

/// Identifiers and the transaction time the database minted for this attempt.
pub(super) struct Clock {
    pub(super) transition: String,
    pub(super) now: DateTime<Utc>,
}

pub(super) enum Decision {
    OutsideContract,
    Stale {
        result: Value,
    },
    Accepted(Accepted),
}

pub(super) struct Accepted {
    pub(super) result: Value,
    pub(super) card_id: String,
    pub(super) next_revision: i32,
    pub(super) moved: bool,
    pub(super) changed: bool,
    pub(super) stage_history: Vec<Value>,
    /// The urgent wake-up message owed to the card's agent, when the move queues one.
    pub(super) decision: Option<Value>,
}

/// The card's only stage, when it is on exactly one stage the caller admits.
pub(super) fn admitted_from<'s>(stages: &'s Value, allows: impl Fn(&str) -> bool) -> Option<&'s str> {
    stage(stages).filter(|from| allows(from))
}

pub(super) fn decide(card: Card, from: &str, request: &Move<'_>, clock: &Clock) -> Decision {
    let Card {
        id,
        stages,
        mut stage_history,
        revision,
        armed,
    } = card;
    let Some(current) = stage(&stages) else {
        return Decision::OutsideContract;
    };
    if i64::from(revision) != request.expected {
        return Decision::Stale {
            result: json!({"status":"rejected", "transitionId":clock.transition, "itemId":request.card,
                "code":"stale", "reason":format!("The card changed (now revision {revision}, in {current}). Retry with expectedRevision {revision} if the move still applies.")}),
        };
    }
    if current != from {
        return Decision::OutsideContract;
    }

    let moved = from != request.stage;
    let Some(next_revision) = revision.checked_add(i32::from(moved)) else {
        return Decision::OutsideContract;
    };
    if moved {
        append_history(&mut stage_history, from, request, clock.now);
    }
    let queued = moved && request.queue_stage_move && request.cause != "run_start";
    let decision = queued.then(|| {
        json!({"type":"sendMessage", "idempotencyKey":format!("factory-stage:{}", clock.transition),
            "message":format!("This work was moved from the {from} stage to the {} stage.", request.stage),
            "priority":"urgent", "idleBehavior":"wake"})
    });
    let decisions = match &decision {
        Some(decision) => json!([decision]),
        None => json!([]),
    };
    let result = json!({"status":"accepted", "transitionId":clock.transition, "itemId":id,
        "revision":next_revision, "stage":request.stage, "decisions":decisions});
    Decision::Accepted(Accepted {
        result,
        card_id: id,
        next_revision,
        moved,
        changed: moved || armed,
        stage_history,
        decision,
    })
}

fn stage(stages: &Value) -> Option<&str> {
    let [only] = stages.as_array()?.as_slice() else {
        return None;
    };
    only.as_str()
}

fn append_history(entries: &mut Vec<Value>, from: &str, request: &Move<'_>, now: DateTime<Utc>) {
    let timestamp = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    if let Some(entry) = entries.iter_mut().rev().find_map(|entry| {
        let object = entry.as_object_mut()?;
        (object.get("stage").and_then(Value::as_str) == Some(from)
            && !object.contains_key("exitedAt"))
        .then_some(object)
    }) {
        entry.insert("exitedAt".to_owned(), json!(timestamp));
        entry.insert("exitedBy".to_owned(), json!(request.actor));
    }
    entries.push(json!({"stage":request.stage, "enteredAt":timestamp, "by":request.actor}));
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, Utc};
    use serde_json::json;

    use super::{Accepted, Card, Clock, Decision, Move, admitted_from, decide};

    fn request<'a>(stage: &'a str, expected: i64, cause: &'a str) -> Move<'a> {
        Move {
            org: "local",
            project: "local",
            actor: "human",
            card: "card-1",
            board: "delivery",
            board_id: "board-1",
            board_revision: 1,
            stage,
            expected,
            ingress: "req-1",
            cause,
            queue_stage_move: true,
        }
    }

    fn clock() -> Clock {
        Clock {
            transition: "t-1".to_owned(),
            now: DateTime::<Utc>::UNIX_EPOCH,
        }
    }

    fn card(stage: &str, revision: i32, armed: bool) -> Card {
        Card {
            id: "card-1".to_owned(),
            stages: json!([stage]),
            stage_history: vec![json!({"stage":"todo", "enteredAt":"1970-01-01T00:00:00.000Z", "by":"human"})],
            revision,
            armed,
        }
    }

    fn accepted(decision: Decision) -> Accepted {
        let Decision::Accepted(accepted) = decision else {
            panic!("expected an accepted move");
        };
        accepted
    }

    #[test]
    fn admits_only_a_single_allowed_stage() {
        let allow_all = |_: &str| true;
        assert_eq!(admitted_from(&json!(["todo"]), allow_all), Some("todo"));
        assert_eq!(admitted_from(&json!(["todo", "doing"]), allow_all), None);
        assert_eq!(admitted_from(&json!([]), allow_all), None);
        assert_eq!(admitted_from(&json!(["todo"]), |_| false), None);
    }

    #[test]
    fn a_revision_mismatch_is_stale_and_writes_nothing() {
        let decision = decide(card("todo", 3, false), "todo", &request("doing", 2, "human"), &clock());
        let Decision::Stale { result } = decision else {
            panic!("expected a stale rejection");
        };
        assert_eq!(result["status"], "rejected");
        assert_eq!(result["code"], "stale");
        assert_eq!(result["transitionId"], "t-1");
        assert!(result["reason"].as_str().is_some_and(|reason| reason.contains("expectedRevision 3")));
    }

    #[test]
    fn a_card_that_moved_away_from_the_snapshot_is_outside_the_contract() {
        let decision = decide(card("doing", 2, false), "todo", &request("done", 2, "human"), &clock());
        assert!(matches!(decision, Decision::OutsideContract));
    }

    #[test]
    fn a_revision_at_the_limit_cannot_advance() {
        let decision = decide(card("todo", i32::MAX, false), "todo", &request("doing", i64::from(i32::MAX), "human"), &clock());
        assert!(matches!(decision, Decision::OutsideContract));
    }

    #[test]
    fn a_move_advances_the_revision_and_closes_the_open_history_entry() {
        let decision = decide(card("todo", 2, true), "todo", &request("doing", 2, "human"), &clock());
        let accepted = accepted(decision);
        assert_eq!(accepted.next_revision, 3);
        assert!(accepted.moved && accepted.changed);
        assert_eq!(accepted.card_id, "card-1");
        assert_eq!(accepted.result["status"], "accepted");
        assert_eq!(accepted.result["revision"], 3);
        assert_eq!(accepted.stage_history.len(), 2);
        assert_eq!(accepted.stage_history[0]["exitedBy"], "human");
        assert_eq!(accepted.stage_history[0]["exitedAt"], "1970-01-01T00:00:00.000Z");
        assert_eq!(accepted.stage_history[1]["stage"], "doing");
        assert_eq!(accepted.stage_history[1]["enteredAt"], "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn a_move_queues_one_urgent_wake_message_keyed_by_transition() {
        let accepted = accepted(decide(card("todo", 2, false), "todo", &request("doing", 2, "human"), &clock()));
        let decision = accepted.decision.expect("a queued decision");
        assert_eq!(decision["idempotencyKey"], "factory-stage:t-1");
        assert_eq!(decision["priority"], "urgent");
        assert_eq!(accepted.result["decisions"], json!([decision]));
    }

    #[test]
    fn a_run_start_move_or_a_same_stage_move_queues_nothing() {
        let run_start = accepted(decide(card("todo", 2, false), "todo", &request("doing", 2, "run_start"), &clock()));
        assert!(run_start.decision.is_none());
        assert_eq!(run_start.result["decisions"], json!([]));

        let same = accepted(decide(card("todo", 2, false), "todo", &request("todo", 2, "human"), &clock()));
        assert!(!same.moved && !same.changed);
        assert_eq!(same.next_revision, 2);
        assert_eq!(same.stage_history.len(), 1);
    }

    #[test]
    fn a_same_stage_move_on_an_armed_card_clears_arming_without_moving() {
        let accepted = accepted(decide(card("todo", 2, true), "todo", &request("todo", 2, "human"), &clock()));
        assert!(!accepted.moved);
        assert!(accepted.changed);
        assert_eq!(accepted.next_revision, 2);
    }
}
