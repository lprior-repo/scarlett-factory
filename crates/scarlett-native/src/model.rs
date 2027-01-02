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
    pub target_percent: f64,
    pub current_percent: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Goal {
    pub id: String,
    pub title: String,
    pub key_results: Vec<KeyResult>,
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FlowRun {
    pub id: String,
    pub status: String,
    pub execution: Option<i64>,
    pub next_seq: i64,
    pub created_at: String,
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

#[derive(Deserialize)]
struct GoalsDto {
    goals: Vec<GoalDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GoalDto {
    id: String,
    title: String,
    key_results: Vec<KeyResultDto>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyResultDto {
    id: String,
    target_percent: f64,
    current_percent: Option<f64>,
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
struct RunsDto {
    runs: Vec<RunDto>,
    next_cursor: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
struct RunDto {
    run_id: String,
    status: String,
    execution: Option<i64>,
    next_seq: i64,
    created_at: String,
}

fn measure(dto: MeasureDto) -> Measure {
    Measure {
        value: dto.value,
        previous: dto.previous,
        signal: dto.signal.to_string(),
    }
}

fn run(dto: RunDto) -> FlowRun {
    FlowRun {
        id: dto.run_id,
        status: dto.status,
        execution: dto.execution,
        next_seq: dto.next_seq,
        created_at: dto.created_at,
    }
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
            key_results: goal
                .key_results
                .into_iter()
                .map(|result| KeyResult {
                    id: result.id,
                    target_percent: result.target_percent,
                    current_percent: result.current_percent,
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
    Ok((dto.runs.into_iter().map(run).collect(), dto.next_cursor))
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
            .and_then(|error| error.as_str())
            .filter(|_| error.is_some_and(|error| error.is_object()))
            .or_else(|| {
                error
                    .and_then(|error| error.get("code"))
                    .and_then(Value::as_str)
            })
            .or_else(|| {
                value
                    .as_ref()
                    .and_then(|value| value.get("error"))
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
            br#"{"goals":[{"id":"g1","title":"Publish","since":"now","keyResults":[{"id":"k1","metric":"cards_published_unaided","targetPercent":80.0,"currentPercent":null,"cards":{"started":0,"published":0,"unaided":0}}]}]}"#,
        )
        .unwrap();
        assert_eq!(goals[0].title, "Publish");
        assert_eq!(goals[0].key_results[0].current_percent, None);
    }

    #[test]
    fn flow_rows_use_run_id() {
        let (runs, cursor) = decode_runs(
            br#"{"runs":[{"run_id":"r1","status":"success","execution":null,"next_seq":4,"created_at":"now"}],"next_cursor":null}"#,
        )
        .unwrap();
        assert_eq!(runs[0].id, "r1");
        assert_eq!(cursor, None);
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
