//! Replays `rust/parity/dispatcher-oracle/route-effects.mjs` (`linear-renamed`): the shipped
//! `DispatcherEngine#upsertLinkedItem` finds the Linear card by its `linearIssueId` when the issue's
//! source key changed, then requests the move. `linear_card_by_issue_id` must pick that card and the
//! reconciliation tail must build the same move. The fixture's shared cards are not terminal: the
//! work board's intake is not a terminal phase.

use std::error::Error;

use factory_board_engine::decision_route::ChainLink;
use factory_board_engine::linked_keep::{
    ExistingCard, KeepContext, KeepStep, KeptFlow, Upserted, keep_routed_card, reconcile_kept,
};
use factory_board_engine::linked_renamed::{LinearCandidate, linear_card_by_issue_id};
use factory_board_engine::requested_decision::RequestedDecision;
use serde_json::Value;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/linear_renamed.jsonl");

fn text_field<'a>(value: &'a Value, field: &str) -> Result<&'a str, Box<dyn Error>> {
    Ok(value[field].as_str().ok_or(field.to_owned())?)
}

#[test]
fn renamed_linear_card_move_matches_the_shipped_dispatcher() -> TestResult {
    let mut graded = 0usize;
    for line in FIXTURE.lines() {
        let fixture: Value = serde_json::from_str(line)?;
        let decision: RequestedDecision = serde_json::from_value(fixture["decision"].clone())?;
        let shared = fixture["shared"].as_array().ok_or("shared")?;
        let candidates: Vec<LinearCandidate<'_>> = shared
            .iter()
            .map(|card| LinearCandidate {
                integration_id: card["integrationId"].as_str(),
                linear_issue_id: card["linearIssueId"].as_str(),
                terminal: card["terminal"].as_bool().unwrap_or(true),
            })
            .collect();
        let index = linear_card_by_issue_id(&decision, &candidates).ok_or("no linear card")?;
        assert_eq!(
            text_field(&shared[index], "id")?,
            text_field(&fixture["move"], "workItemId")?
        );

        let existing = &fixture["existing"];
        let target = keep_routed_card(
            &decision,
            &ExistingCard {
                board: existing["board"].as_str(),
                placed_by_intake_route: existing["metadata"]["intakeRouteId"].is_string(),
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
            materialized_by_decision: false,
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

#[test]
fn linear_lookup_prefers_an_unfinished_card_and_ignores_other_sources() -> TestResult {
    let fixture: Value = serde_json::from_str(FIXTURE.lines().next().ok_or("empty fixture")?)?;
    let decision: RequestedDecision = serde_json::from_value(fixture["decision"].clone())?;
    let cards = [
        LinearCandidate {
            integration_id: Some("linear"),
            linear_issue_id: Some("lin-1"),
            terminal: true,
        },
        LinearCandidate {
            integration_id: Some("linear"),
            linear_issue_id: Some("lin-1"),
            terminal: false,
        },
    ];
    assert_eq!(linear_card_by_issue_id(&decision, &cards), Some(1));
    let finished_only = [LinearCandidate {
        integration_id: Some("linear"),
        linear_issue_id: Some("lin-1"),
        terminal: true,
    }];
    assert_eq!(linear_card_by_issue_id(&decision, &finished_only), Some(0));
    let mut github: RequestedDecision = decision.clone();
    github.source = factory_board_engine::requested_decision::WorkItemSource::GithubIssue;
    assert_eq!(linear_card_by_issue_id(&github, &cards), None);
    Ok(())
}
