//! Replays `rust/parity/dispatcher-oracle/route-effects.mjs` (`keep-reconciled`), which executes the
//! shipped `DispatcherEngine#upsertLinkedItem` over the real board engine for an existing card that
//! the decision keeps. The move the tail requests must match what `linked_keep` builds from the same
//! decision, existing card and upserted item.

use std::error::Error;

use factory_board_engine::decision_route::ChainLink;
use factory_board_engine::linked_keep::{
    ExistingCard, KeepContext, KeepStep, KeptFlow, Upserted, keep_routed_card, reconcile_kept,
};
use factory_board_engine::requested_decision::RequestedDecision;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/keep_reconciled.jsonl");

fn text_field<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(value[field].as_str().ok_or(field.to_owned())?)
}

#[test]
fn kept_card_move_matches_the_shipped_dispatcher() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let fixture: Value = serde_json::from_str(line)?;
        let decision: RequestedDecision = serde_json::from_value(fixture["decision"].clone())?;
        let existing = &fixture["existing"];
        let placed_by_intake_route = existing["metadata"]["intakeRouteId"].is_string();
        let target = keep_routed_card(
            &decision,
            &ExistingCard {
                board: existing["board"].as_str(),
                placed_by_intake_route,
            },
            None,
        );
        let upserted = &fixture["upserted"];
        let stages: Vec<String> = serde_json::from_value(upserted["stages"].clone())?;
        let item = Upserted {
            id: text_field(upserted, "id")?,
            board: upserted["board"].as_str(),
            stages: &stages,
            revision: upserted["revision"].as_u64().ok_or("revision")?,
            materialized_by_decision: upserted["metadata"]["factoryRuleMaterializationKey"]
                .as_str()
                == Some(decision.idempotency_key.as_str()),
        };
        let chain: Vec<ChainLink> = serde_json::from_value(fixture["move"]["causalChain"].clone())?;
        let ctx = KeepContext {
            org_id: text_field(&fixture["move"], "orgId")?,
            factory_project_id: text_field(&fixture["move"], "factoryProjectId")?,
            causal_chain: &chain,
        };
        let flow = KeptFlow {
            is_pull_request: false,
            item_board_pr_review: None,
        };
        let step = reconcile_kept(
            &decision,
            &target,
            text_field(&fixture, "initialPhase")?,
            &item,
            &flow,
            &ctx,
        )
        .map_err(|refused| format!("{refused:?}"))?;
        let KeepStep::Move(request) = step else {
            return Err("expected the dispatcher to request a move".into());
        };
        assert_eq!(serde_json::to_value(&request)?, fixture["move"]);
        graded += 1;
    }
    assert!(graded > 0, "fixture has no scenarios");
    Ok(())
}
