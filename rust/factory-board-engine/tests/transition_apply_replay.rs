//! Replays `rust/parity/dispatcher-oracle/route-effects.mjs` (`transition-applies`, `transition-message`),
//! which executes the shipped `DispatcherEngine#applyTransition` over the real board engine. The move the
//! dispatcher requested and the message it queued must match what `transition_apply` and
//! `transition_message` build from the same claimed decision.

use std::error::Error;

use factory_board_engine::decision_route::ChainLink;
use factory_board_engine::event_routing::untrusted_pull_request_event;
use factory_board_engine::transition_apply::{
    Actor, EventFacts, TransitionInput, Verdict, move_request, refusal,
};
use factory_board_engine::transition_message::{
    MessageScope, QueueOutcome, TransitionText, message_commit, queue_error,
};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/transition_apply.jsonl");

fn text_field<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(value[field].as_str().ok_or(field.to_owned())?)
}

#[test]
fn applied_transition_and_queued_message_match_the_shipped_dispatcher() -> TestResult {
    let mut graded = 0usize;
    let mut saw_reenter = false;
    let mut saw_message = false;
    for line in FIXTURE.lines() {
        let fixture: Value = serde_json::from_str(line)?;
        let record = &fixture["record"];
        let decision = &record["decision"];
        let move_args = &fixture["move"];
        let next_chain: Vec<ChainLink> = serde_json::from_value(move_args["causalChain"].clone())?;
        let approved_by = record["approvedBy"].as_str();
        let input = TransitionInput {
            org_id: text_field(record, "orgId")?,
            factory_project_id: text_field(record, "factoryProjectId")?,
            idempotency_key: text_field(record, "idempotencyKey")?,
            approved_by,
            work_item_id: text_field(record, "workItemId")?,
            item_revision: move_args["expectedRevision"]
                .as_u64()
                .ok_or("expectedRevision")?,
            board: text_field(decision, "board")?,
            stage: text_field(decision, "stage")?,
            reenter: decision["reenter"].as_bool() == Some(true),
            event: None,
        };
        let request = move_request(&input, &next_chain);
        assert_eq!(
            serde_json::to_value(&request)?,
            *move_args,
            "{}",
            fixture["scenario"]
        );
        saw_reenter |= input.reenter;

        if !fixture["message"].is_null() {
            let commit_args = &fixture["message"];
            let record_actor: Actor = serde_json::from_value(record["actor"].clone())?;
            let text = decision["message"]["text"].as_str().ok_or("message.text")?;
            let role = decision["message"]["role"].as_str();
            let scope = MessageScope {
                org_id: input.org_id,
                factory_project_id: input.factory_project_id,
                work_item_id: input.work_item_id,
                idempotency_key: input.idempotency_key,
                moved_revision: commit_args["expectedRevision"]
                    .as_u64()
                    .ok_or("expectedRevision")?,
                record_actor: Some(&record_actor),
                event: None,
            };
            let commit = message_commit(&scope, Some(TransitionText { text, role }), &next_chain)
                .ok_or("message commit")?;
            assert_eq!(
                serde_json::to_value(&commit)?,
                *commit_args,
                "{}",
                fixture["scenario"]
            );
            saw_message = true;
        }
        graded += 1;
    }
    assert_eq!(graded, 2);
    assert!(saw_reenter, "the fixture must exercise a reentering move");
    assert!(saw_message, "the fixture must exercise a queued message");
    Ok(())
}

#[test]
fn rejected_replay_throws_retryable_unless_stale() -> TestResult {
    let stale = refusal(Verdict::Rejected {
        code: Some("stale"),
        reason: "moved",
    })
    .ok_or("a rejected verdict refuses")?;
    assert!(!stale.retryable);
    let conflict = refusal(Verdict::Rejected {
        code: Some("conflict"),
        reason: "busy",
    })
    .ok_or("a rejected verdict refuses")?;
    assert!(conflict.retryable);
    let uncoded = refusal(Verdict::Rejected {
        code: None,
        reason: "busy",
    })
    .ok_or("a rejected verdict refuses")?;
    assert!(
        uncoded.retryable,
        "an uncoded refusal is retryable (undefined !== \"stale\")"
    );
    assert_eq!(refusal(Verdict::Accepted), None);
    Ok(())
}

#[test]
fn queue_outcome_is_read_as_the_dispatcher_reads_it() {
    assert_eq!(queue_error(QueueOutcome::Missing), None);
    assert_eq!(
        queue_error(QueueOutcome::Result {
            status: Some("accepted")
        }),
        None
    );
    assert_eq!(
        queue_error(QueueOutcome::Result {
            status: Some("duplicate")
        })
        .as_deref(),
        Some("Factory transition message was not queued: duplicate."),
    );
    assert_eq!(
        queue_error(QueueOutcome::Result { status: None }).as_deref(),
        Some("Factory transition message was not queued: unknown."),
    );
    assert_eq!(
        queue_error(QueueOutcome::Stale).as_deref(),
        Some("Factory transition message was not queued: the work item changed concurrently."),
    );
}

#[test]
fn untrusted_pull_request_messages_persist_and_dispatcher_actor_stands_in() -> TestResult {
    let scope = MessageScope {
        org_id: "org-1",
        factory_project_id: "p-1",
        work_item_id: "w-1",
        idempotency_key: "k-pr",
        moved_revision: 3,
        record_actor: None,
        event: Some(EventFacts {
            kind: "pull_request.opened",
            actor_trusted: Some(false),
        }),
    };
    let text = TransitionText {
        text: "look",
        role: None,
    };
    let commit = message_commit(&scope, Some(text), &[]).ok_or("message commit")?;
    assert_eq!(
        serde_json::to_value(&commit.decisions[0])?["idleBehavior"],
        json!("persist")
    );
    assert_eq!(
        commit.actor,
        Actor::System {
            id: "factory-rule-dispatcher".into()
        }
    );
    assert!(untrusted_pull_request_event("pull_request.opened", None));
    assert!(!untrusted_pull_request_event(
        "pull_request.merged",
        Some(false)
    ));
    Ok(())
}
