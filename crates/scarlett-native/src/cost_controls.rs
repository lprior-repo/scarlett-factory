use serde::Deserialize;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CostBudgets {
    pub project_id: String,
    pub revision: i64,
    pub budgets: Vec<Budget>,
    pub as_of: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Budget {
    pub budget_id: String,
    pub goal_id: Option<String>,
    pub tier: String,
    pub unit: String,
    pub period: String,
    pub limit: String,
    pub spent: Option<String>,
    pub reserved: Option<String>,
    pub remaining: Option<String>,
    pub state: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RoutingRecommendations {
    pub recommendations: Vec<Recommendation>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recommendation {
    pub recommendation_id: String,
    pub revision: i64,
    pub status: String,
    pub task_type: String,
    pub repo_area: Option<String>,
    pub current: RouteTarget,
    pub proposed: RouteTarget,
    pub reason_codes: Vec<String>,
    pub evidence: Evidence,
    pub created_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RouteTarget {
    pub tier: Option<String>,
    pub model: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Evidence {
    pub from: Option<String>,
    pub to: Option<String>,
    pub samples: i64,
    pub escalation_rate: Option<f64>,
    pub spend_micro_usd: Option<String>,
    pub cost_per_outcome_micro_usd: Option<String>,
    pub outcome_points: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CostBudgetsDto {
    project_id: String,
    revision: i64,
    budgets: Vec<BudgetDto>,
    as_of: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BudgetDto {
    budget_id: String,
    goal_id: Option<String>,
    tier: String,
    unit: String,
    period: String,
    limit: String,
    spent: Option<String>,
    #[serde(default)]
    reserved: Option<String>,
    remaining: Option<String>,
    state: String,
    updated_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecommendationsDto {
    recommendations: Vec<RecommendationDto>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RecommendationDto {
    recommendation_id: String,
    revision: i64,
    status: String,
    task_type: String,
    repo_area: Option<String>,
    current: RouteTargetDto,
    proposed: RouteTargetDto,
    reason_codes: Vec<String>,
    evidence: EvidenceDto,
    created_at: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct RouteTargetDto {
    tier: Option<String>,
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EvidenceDto {
    from: Option<String>,
    to: Option<String>,
    samples: i64,
    escalation_rate: Option<f64>,
    spend: Option<SpendDto>,
    cost_per_outcome_point: Option<CostPerOutcomeDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SpendDto {
    micro_usd: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CostPerOutcomeDto {
    micro_usd: String,
    outcome_points: String,
}

pub fn decode_cost_budgets(bytes: &[u8]) -> Result<CostBudgets, String> {
    let dto: CostBudgetsDto = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    Ok(CostBudgets {
        project_id: dto.project_id,
        revision: dto.revision,
        budgets: dto.budgets.into_iter().map(|budget| Budget {
            budget_id: budget.budget_id,
            goal_id: budget.goal_id,
            tier: budget.tier,
            unit: budget.unit,
            period: budget.period,
            limit: budget.limit,
            spent: budget.spent,
            reserved: budget.reserved,
            remaining: budget.remaining,
            state: budget.state,
            updated_at: budget.updated_at,
        }).collect(),
        as_of: dto.as_of,
    })
}

pub fn validate_recommendation_cursor(value: &str) -> Result<(), String> {
    let valid = value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        });
    if valid {
        Ok(())
    } else {
        Err("Recommendation cursor must be a hyphenated UUID".into())
    }
}

pub fn decode_recommendations(bytes: &[u8]) -> Result<RoutingRecommendations, String> {
    let dto: RecommendationsDto = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let recommendations = dto.recommendations.into_iter().map(|recommendation| {
            let evidence = recommendation.evidence;
            let cost = evidence.cost_per_outcome_point;
            Recommendation {
                recommendation_id: recommendation.recommendation_id,
                revision: recommendation.revision,
                status: recommendation.status,
                task_type: recommendation.task_type,
                repo_area: recommendation.repo_area,
                current: RouteTarget { tier: recommendation.current.tier, model: recommendation.current.model },
                proposed: RouteTarget { tier: recommendation.proposed.tier, model: recommendation.proposed.model },
                reason_codes: recommendation.reason_codes,
                evidence: Evidence {
                    from: evidence.from,
                    to: evidence.to,
                    samples: evidence.samples,
                    escalation_rate: evidence.escalation_rate,
                    spend_micro_usd: evidence.spend.map(|spend| spend.micro_usd),
                    cost_per_outcome_micro_usd: cost.as_ref().map(|cost| cost.micro_usd.clone()),
                    outcome_points: cost.map(|cost| cost.outcome_points),
                },
                created_at: recommendation.created_at,
            }
        }).collect::<Vec<_>>();
    for recommendation in &recommendations {
        validate_recommendation_cursor(&recommendation.recommendation_id)?;
    }
    if let Some(cursor) = &dto.next_cursor {
        validate_recommendation_cursor(cursor)?;
        if recommendations.last().map(|row| &row.recommendation_id) != Some(cursor) {
            return Err("nextCursor must identify the last returned recommendation".into());
        }
    }
    Ok(RoutingRecommendations {
        recommendations,
        next_cursor: dto.next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_cost_budgets_fixture_preserves_known_and_unknown_totals() {
        let report = decode_cost_budgets(include_bytes!("../fixtures/cost-budgets.json")).unwrap();
        assert_eq!(report.revision, 3);
        assert_eq!(report.budgets.len(), 2);
        let known = &report.budgets[0];
        assert_eq!(known.spent.as_deref(), Some("2500"));
        assert_eq!(known.reserved.as_deref(), Some("500"));
        assert_eq!(known.remaining.as_deref(), Some("7000"));
        let unknown = &report.budgets[1];
        assert_eq!(unknown.goal_id, None);
        assert_eq!(unknown.spent, None);
        assert_eq!(unknown.reserved.as_deref(), Some("0"));
        assert_eq!(unknown.remaining, None);
        assert_eq!(unknown.state, "unknown");
    }

    #[test]
    fn shared_recommendations_fixture_preserves_route_evidence() {
        let report = decode_recommendations(include_bytes!("../fixtures/cost-recommendations.json")).unwrap();
        assert_eq!(report.recommendations.len(), 1);
        assert_eq!(report.next_cursor, None);
        let recommendation = &report.recommendations[0];
        assert_eq!(recommendation.status, "pending");
        assert_eq!(recommendation.current.tier.as_deref(), Some("standard"));
        assert_eq!(recommendation.proposed.tier.as_deref(), Some("premium"));
        assert_eq!(recommendation.evidence.samples, 12);
        assert_eq!(recommendation.evidence.escalation_rate, Some(0.25));
        assert_eq!(recommendation.evidence.spend_micro_usd.as_deref(), Some("2400"));
        assert_eq!(recommendation.evidence.cost_per_outcome_micro_usd, None);
        assert_eq!(recommendation.evidence.outcome_points, None);
    }

    #[test]
    fn empty_budgets_and_null_coverage_remain_distinct() {
        let empty = decode_cost_budgets(br#"{"projectId":"p1","revision":2,"budgets":[],"asOf":"2027-01-01T00:00:00Z"}"#).unwrap();
        assert!(empty.budgets.is_empty());
        let report = decode_cost_budgets(br#"{"projectId":"p1","revision":2,"budgets":[{"budgetId":"b1","goalId":null,"tier":"cheap","unit":"microUsd","period":"daily","limit":"1000","spent":null,"remaining":null,"state":"active","updatedAt":"2027-01-01T00:00:00Z"}],"asOf":"2027-01-01T00:00:00Z"}"#).unwrap();
        assert_eq!(report.budgets[0].spent, None);
        assert_eq!(report.budgets[0].remaining, None);
        assert_eq!(report.budgets[0].reserved, None);
        assert_eq!(report.budgets[0].limit, "1000");
        let reserved = decode_cost_budgets(br#"{"projectId":"p1","revision":2,"budgets":[{"budgetId":"b1","goalId":null,"tier":"cheap","unit":"microUsd","period":"daily","limit":"1000","spent":"600","reserved":"200","remaining":"400","state":"active","updatedAt":"2027-01-01T00:00:00Z"}],"asOf":"2027-01-01T00:00:00Z"}"#).unwrap();
        assert_eq!(reserved.budgets[0].spent.as_deref(), Some("600"));
        assert_eq!(reserved.budgets[0].reserved.as_deref(), Some("200"));
    }

    #[test]
    fn recommendation_evidence_preserves_nullable_values() {
        let report = decode_recommendations(br#"{"recommendations":[{"recommendationId":"00000000-0000-0000-0000-000000000001","revision":3,"status":"pending","taskType":"review","repoArea":null,"current":{"tier":"smart","model":null},"proposed":{"tier":"cheap","model":"local"},"reasonCodes":["low_cost"],"evidence":{"from":"2027-01-01T00:00:00Z","to":"2027-01-02T00:00:00Z","samples":0,"escalationRate":null,"spend":null,"costPerOutcomePoint":null},"createdAt":"2027-01-02T00:00:00Z"}],"nextCursor":null}"#).unwrap();
        let recommendation = &report.recommendations[0];
        assert_eq!(recommendation.evidence.samples, 0);
        assert_eq!(recommendation.evidence.spend_micro_usd, None);
        assert_eq!(recommendation.current.model, None);
        assert_eq!(report.next_cursor, None);
        let nullable_tier = decode_recommendations(br#"{"recommendations":[{"recommendationId":"00000000-0000-0000-0000-000000000001","revision":3,"status":"pending","taskType":"review","repoArea":null,"current":{"tier":null,"model":"runtime-model"},"proposed":{"tier":null,"model":null},"reasonCodes":[],"evidence":{"from":"2027-01-01T00:00:00Z","to":"2027-01-02T00:00:00Z","samples":0,"escalationRate":null,"spend":null,"costPerOutcomePoint":null},"createdAt":"2027-01-02T00:00:00Z"}],"nextCursor":null}"#).unwrap();
        assert_eq!(nullable_tier.recommendations[0].current.tier, None);
        assert_eq!(nullable_tier.recommendations[0].current.model.as_deref(), Some("runtime-model"));
        let nullable_times = decode_recommendations(br#"{"recommendations":[{"recommendationId":"00000000-0000-0000-0000-000000000001","revision":3,"status":"pending","taskType":"review","repoArea":null,"current":{"tier":null,"model":"runtime-model"},"proposed":{"tier":null,"model":null},"reasonCodes":[],"evidence":{"from":null,"to":null,"samples":0,"escalationRate":null,"spend":null,"costPerOutcomePoint":null},"createdAt":"2027-01-02T00:00:00Z"}],"nextCursor":null}"#).unwrap();
        assert_eq!(nullable_times.recommendations[0].evidence.from, None);
        assert_eq!(nullable_times.recommendations[0].evidence.to, None);
    }

    #[test]
    fn populated_recommendation_evidence_preserves_decimal_strings() {
        let report = decode_recommendations(br#"{"recommendations":[{"recommendationId":"00000000-0000-0000-0000-000000000001","revision":3,"status":"pending","taskType":"review","repoArea":"api","current":{"tier":"smart","model":"remote"},"proposed":{"tier":"cheap","model":"local"},"reasonCodes":["low_cost"],"evidence":{"from":"2027-01-01T00:00:00Z","to":"2027-01-02T00:00:00Z","samples":12,"escalationRate":0.25,"spend":{"microUsd":"1250000"},"costPerOutcomePoint":{"microUsd":"125","outcomePoints":"10000.00"}},"createdAt":"2027-01-02T00:00:00Z"}],"nextCursor":"00000000-0000-0000-0000-000000000001"}"#).unwrap();
        let evidence = &report.recommendations[0].evidence;
        assert_eq!(evidence.samples, 12);
        assert_eq!(evidence.escalation_rate, Some(0.25));
        assert_eq!(evidence.spend_micro_usd.as_deref(), Some("1250000"));
        assert_eq!(evidence.cost_per_outcome_micro_usd.as_deref(), Some("125"));
        assert_eq!(evidence.outcome_points.as_deref(), Some("10000.00"));
        assert_eq!(report.next_cursor.as_deref(), Some("00000000-0000-0000-0000-000000000001"));
    }

    #[test]
    fn malformed_or_mismatched_recommendation_cursors_are_rejected() {
        assert!(validate_recommendation_cursor("00000000-0000-0000-0000-00000000000G").is_err());
        assert!(validate_recommendation_cursor("00000000-0000-0000-0000-00000000000A").is_ok());
        let mismatched = decode_recommendations(br#"{"recommendations":[],"nextCursor":"00000000-0000-0000-0000-000000000001"}"#);
        assert!(mismatched.is_err());
    }

    #[test]
    fn empty_recommendations_are_successful() {
        let report = decode_recommendations(br#"{"recommendations":[],"nextCursor":null}"#).unwrap();
        assert!(report.recommendations.is_empty());
    }
}
