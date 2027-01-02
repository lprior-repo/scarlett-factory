use super::{GoalsError, GoalsFile};
use serde_json::{Value, json};

fn objective(results: Vec<Value>) -> Value {
    json!({
        "id": "delivery", "factory_project_id": "project", "title": "Deliver changes",
        "since": "2026-12-24T00:00:00Z", "domain": "core", "key_results": results
    })
}

fn parse(objectives: &[Value]) -> Result<GoalsFile, GoalsError> {
    GoalsFile::parse(json!({"objectives": objectives}).to_string().as_bytes())
}

#[test]
fn key_result_limit_includes_leading_indicators() {
    let results = |count| {
        (0..count).map(|n| if n == 0 {
            json!({"id": "publish", "metric": "cards_published_unaided", "target_percent": 80})
        } else {
            json!({"id": format!("runs-{n}"), "metric": "run_success", "target_percent": 90, "leads_to": "publish"})
        }).collect()
    };
    assert!(parse(&[objective(results(5))]).is_ok());
    assert!(matches!(parse(&[objective(results(6))]), Err(GoalsError::TooManyKeyResults(id)) if id == "delivery"));
}

#[test]
fn measured_indicator_can_lead_to_a_human_assessed_outcome() {
    let file = parse(&[objective(vec![
        json!({"id": "customer", "metric": "human_judgment"}),
        json!({"id": "runs", "metric": "run_success", "target_percent": 90, "leads_to": "customer"}),
    ])]).unwrap();
    let results = &file.objectives[0].key_results;
    assert_eq!(results[1].leads_to.as_deref(), Some("customer"));
}

#[test]
fn leading_indicators_reject_cycles_self_links_and_cross_objective_links() {
    let lagging = json!({"id": "publish", "metric": "cards_published_unaided", "target_percent": 80});
    for target in ["other-result", "runs"] {
        let indicator = json!({"id": "runs", "metric": "run_success", "target_percent": 90, "leads_to": target});
        let mut other = objective(vec![json!({"id": "other-result", "metric": "cards_published_unaided", "target_percent": 80})]);
        other["id"] = json!("other-objective");
        assert!(matches!(parse(&[objective(vec![lagging.clone(), indicator]), other]), Err(GoalsError::InvalidLeadingIndicator(id)) if id == "runs"));
    }
    let mut cyclic = lagging;
    cyclic["leads_to"] = json!("runs");
    let indicator = json!({"id": "runs", "metric": "run_success", "target_percent": 90, "leads_to": "publish"});
    assert!(matches!(parse(&[objective(vec![cyclic, indicator])]), Err(GoalsError::InvalidLeadingIndicator(id)) if id == "publish"));
}
