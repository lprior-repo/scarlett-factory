use super::Check;
use scarlett_core::controller_action::ControllerAction;
use serde_json::Value;
use sqlx::{Postgres, Transaction};

fn classify(kind: &str, result: &Value) -> Option<ControllerAction> {
    use ControllerAction as Action;
    if result["performanceBudgetMet"] == false || (kind == "benchmark" && result["specPassed"] == false) {
        Some(Action::RevertOrFixWithinBudget)
    } else if result["specPassed"] == false {
        if kind == "specification" && result["propertyCheck"] == false {
            Some(Action::ReconsiderOutcome)
        } else {
            Some(Action::StopAreaForRegression)
        }
    } else if result["budgetMet"] == false {
        Some(Action::RequestBudgetApproval)
    } else if result["expectedDeltaMet"] == false {
        Some(Action::ReconsiderOutcome)
    } else {
        None
    }
}

pub(super) async fn record(
    tx: &mut Transaction<'_, Postgres>, check: &Check, result: &Value,
) -> sqlx::Result<()> {
    let Some(action) = classify(&check.check_kind, result) else { return Ok(()); };
    sqlx::query("INSERT INTO scarlett_post_merge_quality_actions
        (org_id,project_id,source_check_id,action,clause_id)
        VALUES ($1,$2,$3,$4::jsonb #>> '{}',$5) ON CONFLICT DO NOTHING")
        .bind(&check.org_id).bind(&check.project_id).bind(check.id)
        .bind(sqlx::types::Json(action)).bind(&check.key_result_id).execute(&mut **tx).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn escaped_defects_and_missed_outcomes_require_different_responses() -> sqlx::Result<()> {
        let mut r = json!({"specPassed":false,"propertyCheck":true});
        assert_eq!(classify("specification", &r), Some(ControllerAction::StopAreaForRegression));
        r["propertyCheck"] = json!(false);
        assert_eq!(classify("specification", &r), Some(ControllerAction::ReconsiderOutcome));
        r["specPassed"] = json!(true);
        assert_eq!(classify("specification", &r), None);
        r["expectedDeltaMet"] = json!(false);
        assert_eq!(classify("specification", &r), Some(ControllerAction::ReconsiderOutcome));
        r["performanceBudgetMet"] = json!(false);
        assert_eq!(classify("benchmark", &r), Some(ControllerAction::RevertOrFixWithinBudget));
        Ok(())
    }
}
