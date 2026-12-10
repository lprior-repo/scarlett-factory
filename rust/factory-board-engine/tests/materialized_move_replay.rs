//! Replays `rust/parity/dispatcher-oracle/route-effects.mjs` (`create-linked`), which executes the
//! shipped `DispatcherEngine#upsertLinkedItem` over the real board engine for a decision that
//! materialises a new card. The initial-entry move and the destination move built here must match
//! the two `requestMove` calls the shipped dispatcher made.

use std::error::Error;

use factory_board_engine::decision_route::ChainLink;
use factory_board_engine::linked_keep::KeepContext;
use factory_board_engine::materialized_move::{Materialized, destination_move, initial_entry_move};
use factory_board_engine::requested_decision::RequestedDecision;
use factory_board_engine::transition_apply::Actor;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/create_linked.jsonl");

fn text_field<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(value[field].as_str().ok_or(field.to_owned())?)
}

#[test]
fn materialized_card_moves_match_the_shipped_dispatcher() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let fixture: Value = serde_json::from_str(line)?;
        let decision: RequestedDecision = serde_json::from_value(fixture["decision"].clone())?;
        let initial = &fixture["initial"];
        let chain: Vec<ChainLink> = serde_json::from_value(initial["causalChain"].clone())?;
        let ctx = KeepContext {
            org_id: text_field(initial, "orgId")?,
            factory_project_id: text_field(initial, "factoryProjectId")?,
            causal_chain: &chain,
        };
        let materialized = Materialized {
            decision_key: &decision.idempotency_key,
            work_item_id: text_field(initial, "workItemId")?,
            board: text_field(initial, "board")?,
            initial_phase: text_field(&fixture, "initialPhase")?,
        };
        let created_revision = initial["expectedRevision"]
            .as_u64()
            .ok_or("expectedRevision")?;
        let entry = initial_entry_move(
            &ctx,
            &materialized,
            created_revision,
            Actor::System {
                id: "factory-rule-dispatcher".to_owned(),
            },
        );
        assert_eq!(serde_json::to_value(&entry)?, *initial);

        let initial_revision = fixture["initialResult"]["revision"]
            .as_u64()
            .ok_or("initialResult.revision")?;
        let destination = destination_move(&ctx, &materialized, &decision.stage, initial_revision)
            .ok_or("expected a destination move")?;
        assert_eq!(serde_json::to_value(&destination)?, fixture["destination"]);
        graded += 1;
    }
    assert!(graded > 0, "fixture has no scenarios");
    Ok(())
}

#[test]
fn no_destination_move_when_the_decision_names_the_initial_phase() -> TestResult {
    let chain: Vec<ChainLink> = Vec::new();
    let ctx = KeepContext {
        org_id: "org",
        factory_project_id: "project",
        causal_chain: &chain,
    };
    let materialized = Materialized {
        decision_key: "k",
        work_item_id: "item",
        board: "work",
        initial_phase: "intake",
    };
    assert!(destination_move(&ctx, &materialized, "intake", 1).is_none());
    Ok(())
}
