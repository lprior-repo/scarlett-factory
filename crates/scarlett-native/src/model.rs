use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyResult {
    pub id: String,
    pub target_percent: Option<f64>,
    pub assessment: Option<GoalAssessment>,
    pub current_percent: Option<f64>,
    pub leads_to: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct GoalAssessment {
    pub judgment: String,
    pub assessor: String,
    pub assessed_at: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Goal {
    pub id: String,
    pub title: String,
    pub rust_quality: Option<RustQuality>,
    pub business_outcome: Option<BusinessOutcome>,
    pub key_results: Vec<KeyResult>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct BusinessOutcome {
    pub customer: String,
    pub employee: String,
    pub business: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measure {
    pub value: Option<f64>,
    pub previous: Option<f64>,
    pub signal: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DailyCost {
    pub date: String,
    pub earlier: Option<String>,
    pub later: Option<String>,
    pub cost_usd: Measure,
    pub tokens: Measure,
    pub runs_started: Measure,
    pub runs_with_cost: u64,
    pub runs_with_tokens: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunFilter {
    pub status: Option<String>,
    pub date: String,
}

impl RunFilter {
    pub fn matches(&self, other: &Self) -> bool {
        self.status == other.status && self.date == other.date
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlowRun {
    pub id: String,
    pub work_item_id: Option<String>,
    pub kind: String,
    pub status: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    pub models: Vec<String>,
    pub charged_micro_usd: Option<String>,
    pub provider_reported_micro_usd: Option<String>,
    pub provider_known_calls: Option<u64>,
    pub provider_unknown_calls: Option<u64>,
    pub provider_complete: Option<bool>,
    pub cost_basis: String,
    pub usage: RunUsage,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunUsage {
    pub input_tokens: Option<String>,
    pub output_tokens: Option<String>,
    pub cached_input_tokens: Option<String>,
    pub reasoning_tokens: Option<String>,
    pub known_calls: u64,
    pub unknown_calls: u64,
    pub coverage: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlowRunDetail {
    pub id: String,
    pub report: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub code: String,
    pub message: String,
}

#[derive(Deserialize)]
struct ProjectListDto {
    projects: Vec<ProjectDto>,
}

#[derive(Deserialize)]
struct ProjectDto {
    id: String,
    name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct RustQuality {
    pub domain: String,
    pub key_results: Vec<QualityTarget>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct QualityTarget {
    pub metric: String,
    pub target: String,
}

#[derive(Deserialize)]
struct GoalsDto {
    goals: Vec<GoalDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoalDto {
    id: String,
    title: String,
    rust_quality: Option<RustQuality>,
    business_outcome: Option<BusinessOutcome>,
    key_results: Vec<KeyResultDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyResultDto {
    id: String,
    target_percent: Option<f64>,
    assessment: Option<GoalAssessment>,
    current_percent: Option<f64>,
    leads_to: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DailyDto {
    date: String,
    earlier: Option<String>,
    later: Option<String>,
    cost_usd: MeasureDto,
    tokens: MeasureDto,
    runs_started: MeasureDto,
    runs_with_cost: u64,
    runs_with_tokens: u64,
}

#[derive(Deserialize)]
struct MeasureDto {
    value: Option<f64>,
    previous: Option<f64>,
    signal: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunsDto {
    runs: Vec<RunDto>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunDto {
    run_id: String,
    work_item_id: Option<String>,
    run_kind: String,
    status: String,
    started_at: Option<String>,
    ended_at: Option<String>,
    models: Vec<String>,
    spend: Option<MoneyDto>,
    provider_reported_cost: Option<ProviderCostDto>,
    cost_basis: String,
    usage: UsageDto,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoneyDto {
    micro_usd: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderCostDto {
    micro_usd: String,
    known_calls: u64,
    unknown_calls: u64,
    complete: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct UsageDto {
    input_tokens: Option<String>,
    output_tokens: Option<String>,
    cached_input_tokens: Option<String>,
    reasoning_tokens: Option<String>,
    known_calls: u64,
    unknown_calls: u64,
    coverage: String,
}

fn measure(dto: MeasureDto) -> Measure {
    Measure {
        value: dto.value,
        previous: dto.previous,
        signal: dto.signal.to_string(),
    }
}

fn run(dto: RunDto) -> Result<FlowRun, String> {
    if !matches!(dto.run_kind.as_str(), "factory" | "workflow") {
        return Err("runKind must be factory or workflow".into());
    }
    if !matches!(dto.usage.coverage.as_str(), "complete" | "partial" | "unavailable") {
        return Err("usage coverage is invalid".into());
    }
    if !matches!(dto.cost_basis.as_str(), "ledger" | "provider" | "unavailable") {
        return Err("costBasis is invalid".into());
    }
    Ok(FlowRun {
        id: dto.run_id,
        work_item_id: dto.work_item_id,
        kind: dto.run_kind,
        status: dto.status,
        started_at: dto.started_at,
        ended_at: dto.ended_at,
        models: dto.models,
        charged_micro_usd: dto.spend.map(|spend| spend.micro_usd),
        provider_reported_micro_usd: dto.provider_reported_cost.as_ref().map(|cost| cost.micro_usd.clone()),
        provider_known_calls: dto.provider_reported_cost.as_ref().map(|cost| cost.known_calls),
        provider_unknown_calls: dto.provider_reported_cost.as_ref().map(|cost| cost.unknown_calls),
        provider_complete: dto.provider_reported_cost.map(|cost| cost.complete),
        cost_basis: dto.cost_basis,
        usage: RunUsage {
            input_tokens: dto.usage.input_tokens,
            output_tokens: dto.usage.output_tokens,
            cached_input_tokens: dto.usage.cached_input_tokens,
            reasoning_tokens: dto.usage.reasoning_tokens,
            known_calls: dto.usage.known_calls,
            unknown_calls: dto.usage.unknown_calls,
            coverage: dto.usage.coverage,
        },
    })
}

pub fn decode_project_list(bytes: &[u8]) -> Result<Vec<Project>, String> {
    let dto: ProjectListDto = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    Ok(dto
        .projects
        .into_iter()
        .map(|project| Project {
            id: project.id,
            name: project.name,
        })
        .collect())
}

pub fn decode_goals(bytes: &[u8]) -> Result<Vec<Goal>, String> {
    let dto: GoalsDto = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    Ok(dto
        .goals
        .into_iter()
        .map(|goal| Goal {
            id: goal.id,
            title: goal.title,
            rust_quality: goal.rust_quality,
            business_outcome: goal.business_outcome,
            key_results: goal
                .key_results
                .into_iter()
                .map(|result| KeyResult {
                    id: result.id,
                    target_percent: result.target_percent,
                    assessment: result.assessment,
                    current_percent: result.current_percent,
                    leads_to: result.leads_to,
                })
                .collect(),
        })
        .collect())
}

pub fn decode_daily(bytes: &[u8]) -> Result<DailyCost, String> {
    let dto: DailyDto = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    Ok(DailyCost {
        date: dto.date,
        earlier: dto.earlier,
        later: dto.later,
        cost_usd: measure(dto.cost_usd),
        tokens: measure(dto.tokens),
        runs_started: measure(dto.runs_started),
        runs_with_cost: dto.runs_with_cost,
        runs_with_tokens: dto.runs_with_tokens,
    })
}

pub fn decode_runs(bytes: &[u8]) -> Result<(Vec<FlowRun>, Option<String>), String> {
    let dto: RunsDto = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    Ok((dto.runs.into_iter().map(run).collect::<Result<Vec<_>, _>>()?, dto.next_cursor))
}

pub fn decode_run_detail(bytes: &[u8]) -> Result<FlowRunDetail, String> {
    let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    let id = value
        .get("run_id")
        .or_else(|| value.get("runId"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok(FlowRunDetail {
        id,
        report: value.to_string(),
    })
}

impl ApiError {
    pub fn decode(bytes: &[u8], status: u16) -> Self {
        let value = serde_json::from_slice::<Value>(bytes).ok();
        let error = value.as_ref().and_then(|value| value.get("error"));
        let message = error
            .and_then(Value::as_str)
            .or_else(|| {
                error
                    .and_then(|error| error.get("message"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                value
                    .as_ref()
                    .and_then(|value| value.get("message"))
                    .and_then(Value::as_str)
            })
            .unwrap_or("Request failed")
            .to_owned();
        let code = error
            .and_then(Value::as_str)
            .or_else(|| {
                error
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_str)
            })
            .map(str::to_owned)
            .unwrap_or_else(|| format!("http_{status}"));
        Self { code, message }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nullable_measure_is_not_zero() {
        let daily = decode_daily(
            br#"{
                "date":"2027-01-01","earlier":null,"later":null,
                "costUsd":{"value":null,"previous":null,"signal":{"kind":"no_value"}},
                "tokens":{"value":null,"previous":null,"signal":{"kind":"no_value"}},
                "runsStarted":{"value":null,"previous":null,"signal":{"kind":"no_value"}},
                "runsWithCost":0,"runsWithTokens":0
            }"#,
        )
        .unwrap();
        assert_eq!(daily.cost_usd.value, None);
        assert_eq!(daily.cost_usd.previous, None);
    }

    #[test]
    fn goals_decode_nested_key_results() {
        let goals = decode_goals(
            br#"{"goals":[{"id":"g1","title":"Publish","since":"now","keyResults":[{"id":"k1","metric":"cards_published_unaided","targetPercent":80.0,"currentPercent":null,"cards":{"started":0,"published":0,"unaided":0}},{"id":"r1","metric":"run_success","targetPercent":90.0,"currentPercent":50.0,"leadsTo":"k1"}]}]}"#,
        )
        .unwrap();
        assert_eq!(goals[0].title, "Publish");
        assert_eq!(goals[0].key_results[0].current_percent, None);
        assert_eq!(goals[0].key_results[1].current_percent, Some(50.0));
        assert_eq!(goals[0].key_results[1].leads_to.as_deref(), Some("k1"));
    }

    #[test]
    fn cost_rows_keep_kind_and_cost_sources_separate() {
        let (runs, cursor) = decode_runs(
            br#"{"runs":[{"runId":"r1","workItemId":null,"runKind":"workflow","status":"success","startedAt":"2027-01-01T00:00:00Z","endedAt":null,"models":[],"spend":{"microUsd":"100"},"providerReportedCost":{"microUsd":"80","knownCalls":2,"unknownCalls":1,"complete":false},"costBasis":"ledger","usage":{"inputTokens":"10","outputTokens":null,"cachedInputTokens":"4","reasoningTokens":"2","knownCalls":2,"unknownCalls":1,"coverage":"partial"}}],"nextCursor":null}"#,
        )
        .unwrap();
        assert_eq!(runs[0].id, "r1");
        assert_eq!(runs[0].kind, "workflow");
        assert_eq!(runs[0].work_item_id, None);
        assert_eq!(runs[0].charged_micro_usd.as_deref(), Some("100"));
        assert_eq!(runs[0].provider_reported_micro_usd.as_deref(), Some("80"));
        assert_eq!(runs[0].usage.input_tokens.as_deref(), Some("10"));
        assert_eq!(runs[0].usage.output_tokens, None);
        assert_eq!(runs[0].usage.coverage, "partial");
        assert_eq!(cursor, None);
    }

    #[test]
    fn factory_rows_preserve_unavailable_cost_and_usage() {
        let (runs, _) = decode_runs(
            br#"{"runs":[{"runId":"r1","workItemId":"w1","runKind":"factory","status":"running","startedAt":null,"endedAt":null,"models":[],"spend":null,"providerReportedCost":null,"costBasis":"unavailable","usage":{"inputTokens":null,"outputTokens":null,"cachedInputTokens":null,"reasoningTokens":null,"knownCalls":0,"unknownCalls":0,"coverage":"unavailable"}}],"nextCursor":null}"#,
        )
        .unwrap();
        assert_eq!(runs[0].charged_micro_usd, None);
        assert_eq!(runs[0].provider_reported_micro_usd, None);
        assert_eq!(runs[0].usage.coverage, "unavailable");
    }

    #[test]
    fn shared_cost_runs_fixture_decodes_factory_and_workflow_rows() {
        let (runs, cursor) = decode_runs(include_bytes!("../fixtures/cost-runs.json")).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(cursor, None);
        let factory = &runs[0];
        assert_eq!(factory.id, "factory-kickoff:ab100000-0000-4000-8000-000000000111:1");
        assert_eq!(factory.kind, "factory");
        assert_eq!(factory.status, "success");
        assert_eq!(factory.work_item_id.as_deref(), Some("ab100000-0000-4000-8000-000000000201"));
        assert_eq!(factory.charged_micro_usd.as_deref(), Some("1250"));
        assert_eq!(factory.provider_reported_micro_usd.as_deref(), Some("1200"));
        assert_eq!(factory.models[0], "example-model");
        assert_eq!(factory.usage.input_tokens.as_deref(), Some("1000"));
        assert_eq!(factory.usage.reasoning_tokens, None);
        let workflow = &runs[1];
        assert_eq!(workflow.kind, "workflow");
        assert_eq!(workflow.work_item_id, None);
        assert_eq!(workflow.charged_micro_usd, None);
        assert_eq!(workflow.provider_reported_micro_usd, None);
        assert_eq!(workflow.usage.output_tokens.as_deref(), Some("50"));
        assert_eq!(workflow.usage.coverage, "partial");
    }

    #[test]
    fn empty_results_are_successful() {
        assert!(decode_project_list(br#"{"projects":[]}"#).unwrap().is_empty());
        assert!(decode_goals(br#"{"goals":[]}"#).unwrap().is_empty());
    }

    #[test]
    fn error_string_envelope_is_supported() {
        let error = ApiError::decode(br#"{"error":"unauthorized"}"#, 401);
        assert_eq!(error.message, "unauthorized");
        assert_eq!(error.code, "unauthorized");
    }
}
