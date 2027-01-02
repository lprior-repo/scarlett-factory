use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Run {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub workflow: Value,
    #[serde(default)]
    pub repository: Value,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub timestamps: Timestamps,
    #[serde(default)]
    pub timing: Option<Timing>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub size: Option<String>,
    #[serde(default)]
    pub diff: Option<RunDiff>,
    #[serde(default)]
    pub current_question: Option<Question>,
    #[serde(default)]
    pub children_count: u64,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub retried_from: Option<String>,
    #[serde(default)]
    pub sandbox: Option<Value>,
    #[serde(default)]
    pub pull_request: Option<Value>,
    #[serde(default)]
    pub created_by: Option<Value>,
}

impl Run {
    pub fn status(&self) -> &str {
        self.lifecycle.status.kind.as_str()
    }

    pub fn terminal(&self) -> bool {
        matches!(self.status(), "succeeded" | "failed" | "dead")
    }

    pub fn archived(&self) -> bool {
        self.lifecycle.archived
    }

    pub fn phase(&self) -> Phase {
        match self.status() {
            "failed" | "dead" => Phase::Failed,
            "succeeded" => Phase::Complete,
            "blocked" => Phase::Blocked,
            _ => Phase::Running,
        }
    }

    pub fn workflow_name(&self) -> String {
        named(&self.workflow)
    }

    pub fn repository_name(&self) -> String {
        named(&self.repository)
    }

    pub fn can_cancel(&self) -> bool {
        matches!(
            self.status(),
            "submitted" | "pending" | "runnable" | "starting" | "running" | "paused" | "blocked"
        )
    }

    pub fn can_retry(&self) -> bool {
        self.terminal() && !self.archived()
    }

    pub fn can_archive(&self) -> bool {
        self.terminal() && !self.archived()
    }

    pub fn can_unarchive(&self) -> bool {
        self.archived()
    }

    pub fn can_delete(&self) -> bool {
        self.archived() && self.terminal()
    }

    pub fn needs_approval(&self) -> bool {
        self.lifecycle
            .approval
            .as_ref()
            .is_some_and(|approval| approval.state == "pending")
    }
}

fn named(value: &Value) -> String {
    ["name", "slug", "full_name", "id"]
        .into_iter()
        .find_map(|key| value.get(key).and_then(Value::as_str))
        .unwrap_or("Not available")
        .to_owned()
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Phase {
    Running,
    Blocked,
    Failed,
    Complete,
    Merged,
}

impl Phase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Blocked => "Blocked",
            Self::Failed => "Failed",
            Self::Complete => "Complete",
            Self::Merged => "Merged",
        }
    }

    pub const ALL: [Self; 5] = [
        Self::Running,
        Self::Blocked,
        Self::Failed,
        Self::Complete,
        Self::Merged,
    ];
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Lifecycle {
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub approval: Option<Approval>,
    #[serde(default)]
    pub pending_control: Option<String>,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub archived_at: Option<String>,
    #[serde(default)]
    pub error: Option<Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Approval {
    #[serde(default)]
    pub state: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Status {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Timestamps {
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub last_event_at: Option<String>,
    #[serde(default)]
    pub completed_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Timing {
    #[serde(default)]
    pub wall_time_ms: Option<u64>,
    #[serde(default)]
    pub inference_time_ms: Option<u64>,
    #[serde(default)]
    pub tool_time_ms: Option<u64>,
    #[serde(default)]
    pub active_time_ms: Option<u64>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Usage {
    #[serde(default)]
    pub tokens: Tokens,
    #[serde(default)]
    pub cost: Option<Cost>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Tokens {
    #[serde(default)]
    pub input: Option<u64>,
    #[serde(default)]
    pub output: Option<u64>,
    #[serde(default)]
    pub reasoning: Option<u64>,
    #[serde(default)]
    pub cache_read: Option<u64>,
    #[serde(default)]
    pub cache_write: Option<u64>,
    #[serde(default)]
    pub long_cache_write: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Cost {
    pub usd_micros: u64,
    #[serde(default)]
    pub source: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RunDiff {
    #[serde(default)]
    pub patch: Option<String>,
    #[serde(default)]
    pub summary: Option<DiffSummary>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DiffSummary {
    #[serde(default)]
    pub files_changed: u64,
    #[serde(default)]
    pub additions: u64,
    #[serde(default)]
    pub deletions: u64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(bound(deserialize = "T: Deserialize<'de>"))]
pub struct Page<T> {
    #[serde(default)]
    pub data: Vec<T>,
    #[serde(default)]
    pub meta: PageMeta,
}

impl<T> Default for Page<T> {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            meta: PageMeta::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunEvent {
    #[serde(default)]
    pub run_id: String,
    pub stream_seq: u64,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub id: String,
    pub recorded_at: i64,
    pub item: Value,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct EventPage {
    #[serde(default)]
    pub data: Vec<RunEvent>,
    #[serde(default)]
    pub meta: PageMeta,
    pub event_contract_version: u32,
}

impl EventPage {
    pub fn next_after(&self) -> Option<u64> {
        self.data.iter().map(|event| event.stream_seq).max()
    }
}

impl RunEvent {
    pub fn record(&self) -> Option<&Value> {
        self.item.get("record")
    }

    pub fn record_kind(&self) -> &str {
        self.record()
            .and_then(|record| record.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("event")
    }

    pub fn summary(&self) -> String {
        let record = self.record();
        let kind = self.record_kind();
        let detail = record
            .and_then(|record| record.get("body"))
            .or_else(|| record.and_then(|record| record.get("status")))
            .map(Value::to_string)
            .unwrap_or_default();
        if detail.is_empty() || detail == "null" {
            format!("{} #{}", kind, self.stream_seq)
        } else {
            format!("{} #{} {}", kind, self.stream_seq, detail)
        }
    }

    pub fn log_id(&self) -> Option<&str> {
        self.item.get("log_id").and_then(Value::as_str)
    }

    pub fn display_time(&self) -> String {
        chrono::DateTime::from_timestamp_millis(self.recorded_at).map_or_else(
            || self.recorded_at.to_string(),
            |timestamp| timestamp.format("%Y-%m-%d %H:%M:%S%.3f UTC").to_string(),
        )
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct PageMeta {
    #[serde(default)]
    pub has_more: bool,
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub total_changed: Option<u64>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub degraded: bool,
    #[serde(default)]
    pub degraded_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListQuery {
    pub limit: u64,
    pub offset: u64,
    pub include_archived: bool,
    pub parent_id: Option<String>,
    pub statuses: Vec<String>,
    pub sort: Option<String>,
    pub direction: Direction,
}

impl Default for ListQuery {
    fn default() -> Self {
        Self {
            limit: 25,
            offset: 0,
            include_archived: false,
            parent_id: None,
            statuses: Vec::new(),
            sort: None,
            direction: Direction::Desc,
        }
    }
}

impl ListQuery {
    pub fn page(&self, page: u64) -> Self {
        let mut next = self.clone();
        next.offset = page.saturating_sub(1).saturating_mul(self.limit);
        next
    }

    pub fn page_number(&self) -> u64 {
        if self.limit == 0 {
            1
        } else {
            self.offset / self.limit + 1
        }
    }

    pub fn toggle_sort(&mut self, key: &str) {
        if self.sort.as_deref() == Some(key) {
            self.direction = self.direction.opposite();
        } else {
            self.sort = Some(key.to_owned());
            self.direction = Direction::Desc;
        }
        self.offset = 0;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Direction {
    Asc,
    #[default]
    Desc,
}

impl Direction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Asc => "asc",
            Self::Desc => "desc",
        }
    }

    pub fn opposite(self) -> Self {
        match self {
            Self::Asc => Self::Desc,
            Self::Desc => Self::Asc,
        }
    }
}

impl std::fmt::Display for Direction {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Stage {
    pub id: String,
    pub name: String,
    pub handler: String,
    pub status: String,
    #[serde(default)]
    pub node_id: String,
    #[serde(default = "one")]
    pub visit: u32,
    #[serde(default)]
    pub wall_time_ms: Option<u64>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub graph_visit: Option<u32>,
    #[serde(default)]
    pub resumed_from_stage_id: Option<String>,
    #[serde(default)]
    pub parallel_group_id: Option<String>,
    #[serde(default)]
    pub parallel_branch_index: Option<u32>,
}

const fn one() -> u32 {
    1
}

impl Stage {
    pub fn primary_tab(&self) -> &'static str {
        match self.handler.as_str() {
            "agent" | "prompt" => "Thread",
            "command" => "Logs",
            "human" => "Q&A",
            "conditional" => "Decision",
            "parallel" => "Children",
            "parallel.fan_in" => "Results",
            "wait" => "Status",
            _ => "Summary",
        }
    }

    pub fn agent(&self) -> bool {
        matches!(self.handler.as_str(), "agent" | "prompt")
    }

    pub fn label(&self) -> String {
        format!("{}@{}", self.name, self.visit)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct RunUsage {
    #[serde(default)]
    pub stages: Vec<UsageStage>,
    #[serde(default)]
    pub totals: UsageTotals,
    #[serde(default)]
    pub by_model: Vec<ModelUsage>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct UsageTotals {
    #[serde(default)]
    pub timing: Timing,
    #[serde(default)]
    pub usage: Usage,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct UsageStage {
    pub stage: StageRef,
    #[serde(default)]
    pub model: Option<ModelRef>,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub timing: Timing,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct StageRef {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ModelRef {
    #[serde(default)]
    pub provider: String,
    pub model_id: String,
}

impl ModelRef {
    pub fn label(&self) -> String {
        if self.provider.is_empty() {
            self.model_id.clone()
        } else {
            format!("{}/{}", self.provider, self.model_id)
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ModelUsage {
    pub model: ModelRef,
    pub stages: u64,
    #[serde(default)]
    pub usage: Usage,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Question {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub stage: String,
    pub question_type: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub allow_freeform: bool,
    #[serde(default)]
    pub context_display: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct QuestionOption {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    Yes,
    No,
    Selected { option_key: String },
    MultiSelected { option_keys: Vec<String> },
    Text { text: String },
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct RunFile {
    pub old_file: DiffFile,
    pub new_file: DiffFile,
    #[serde(default)]
    pub change_kind: Option<String>,
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub truncation_reason: Option<String>,
    #[serde(default)]
    pub binary: bool,
    #[serde(default)]
    pub sensitive: bool,
    #[serde(default)]
    pub unified_patch: Option<String>,
}

impl RunFile {
    pub fn path(&self) -> &str {
        if self.new_file.name.is_empty() {
            &self.old_file.name
        } else {
            &self.new_file.name
        }
    }

    pub fn placeholder(&self) -> Option<&'static str> {
        if self.sensitive {
            Some("Contents hidden because this path is sensitive.")
        } else if self.binary {
            Some("Binary file contents are not displayed.")
        } else if self.truncated {
            Some("File contents were omitted because the diff size limit was reached.")
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct DiffFile {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub contents: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ControlAcknowledgement {
    pub outcome: String,
    #[serde(default)]
    pub stage: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct CommandLog {
    pub offset: u64,
    pub next_offset: u64,
    pub total_bytes: u64,
    pub bytes_base64: String,
    pub eof: bool,
}

impl CommandLog {
    pub fn bytes(&self) -> Result<Vec<u8>, &'static str> {
        base64::engine::general_purpose::STANDARD
            .decode(&self.bytes_base64)
            .map_err(|_| "Factory returned invalid base64 command output.")
    }

    pub fn text(&self) -> Result<String, &'static str> {
        String::from_utf8(self.bytes()?)
            .map_err(|_| "Command output is not valid UTF-8 at this byte offset.")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionResult {
    pub action: String,
    pub message: String,
    pub pending: bool,
    pub error: bool,
}

impl ActionResult {
    pub fn pending(action: &str) -> Self {
        Self {
            action: action.to_owned(),
            message: String::new(),
            pending: true,
            error: false,
        }
    }

    pub fn success(action: &str, message: impl Into<String>) -> Self {
        Self {
            action: action.to_owned(),
            message: message.into(),
            pending: false,
            error: false,
        }
    }

    pub fn failure(action: &str, message: impl Into<String>) -> Self {
        Self {
            action: action.to_owned(),
            message: message.into(),
            pending: false,
            error: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadState {
    Loading,
    Ready,
    Empty,
    Error,
}

pub fn timestamp_millis(timestamp: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(timestamp)
        .ok()
        .map(|timestamp| timestamp.timestamp_millis())
}

#[cfg(target_arch = "wasm32")]
pub fn now_millis() -> i64 {
    js_sys::Date::new_0().get_time() as i64
}

#[cfg(not(target_arch = "wasm32"))]
pub fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            elapsed.as_millis().min(i64::MAX as u128) as i64
        })
}

pub fn run_duration_at(run: &Run, now_ms: i64) -> Option<u64> {
    if run.terminal() {
        if let Some(wall_time_ms) = run.timing.as_ref().and_then(|timing| timing.wall_time_ms) {
            return Some(wall_time_ms);
        }
        let start = run
            .timestamps
            .started_at
            .as_deref()
            .and_then(timestamp_millis)?;
        let end = run
            .timestamps
            .completed_at
            .as_deref()
            .or(run.timestamps.last_event_at.as_deref())
            .and_then(timestamp_millis)?;
        return Some(end.saturating_sub(start).max(0) as u64);
    }
    let start = run
        .timestamps
        .started_at
        .as_deref()
        .and_then(timestamp_millis)?;
    Some(now_ms.saturating_sub(start).max(0) as u64)
}

pub fn run_duration(run: &Run) -> Option<u64> {
    run_duration_at(run, now_millis())
}

pub fn display_timestamp(timestamp: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(timestamp).map_or_else(
        |_| timestamp.to_owned(),
        |timestamp| {
            timestamp
                .with_timezone(&chrono::Utc)
                .format("%Y-%m-%d %H:%M:%S UTC")
                .to_string()
        },
    )
}

pub fn duration(milliseconds: u64) -> String {
    let seconds = milliseconds / 1000;
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3600, (seconds % 3600) / 60)
    }
}

pub fn optional_number(value: Option<u64>) -> String {
    value.map_or_else(|| "unknown".to_owned(), |value| value.to_string())
}

pub fn optional_duration(value: Option<u64>) -> String {
    value.map_or_else(|| "unknown".to_owned(), duration)
}

pub fn timing_duration(milliseconds: Option<u64>) -> String {
    milliseconds.map_or_else(|| "—".to_owned(), duration)
}

pub fn tokens(usage: &Usage) -> String {
    format!(
        "{} / {}",
        optional_number(usage.tokens.input),
        optional_number(usage.tokens.output)
    )
}

pub fn cost(usage: &Usage) -> String {
    usage.cost.as_ref().map_or_else(
        || "unknown".to_owned(),
        |cost| format!("${:.6}", cost.usd_micros as f64 / 1_000_000.0),
    )
}

pub fn valid_title(title: &str) -> Result<&str, &'static str> {
    let title = title.trim();
    if title.is_empty() {
        return Err("Run title can't be blank.");
    }
    if title.chars().count() > 100 {
        return Err("Run title must be 100 characters or fewer.");
    }
    Ok(title)
}

pub fn valid_steering(text: &str) -> Result<&str, &'static str> {
    let length = text.chars().count();
    if length == 0 || length > 8192 {
        Err("Steering message must contain between 1 and 8192 characters.")
    } else {
        Ok(text)
    }
}

pub fn filter_runs<'a>(runs: &'a [Run], search: &str, phase: Option<Phase>) -> Vec<&'a Run> {
    let needle = search.trim().to_ascii_lowercase();
    runs.iter()
        .filter(|run| {
            phase.is_none_or(|phase| run.phase() == phase)
                && (needle.is_empty()
                    || [
                        run.title.as_str(),
                        run.repository_name().as_str(),
                        run.workflow_name().as_str(),
                        run.id.as_str(),
                    ]
                    .into_iter()
                    .any(|value| value.to_ascii_lowercase().contains(&needle)))
        })
        .collect()
}

pub fn usage_empty(usage: &RunUsage) -> Option<(&'static str, &'static str)> {
    if usage.stages.is_empty() {
        return Some((
            "No stages yet",
            "Stages will appear as soon as the run starts executing.",
        ));
    }
    usage
        .stages
        .iter()
        .all(|stage| stage.model.is_none())
        .then_some(("No model usage", "This run didn't call any AI models."))
}

pub fn selected_stage<'a>(stages: &'a [Stage], id: Option<&str>) -> Result<Option<&'a Stage>, ()> {
    match id {
        Some(id) => stages
            .iter()
            .find(|stage| stage.id == id)
            .map(Some)
            .ok_or(()),
        None => Ok(stages.first()),
    }
}

pub fn timeline_entry(stage: &Stage) -> (&'static str, String) {
    match stage.status.as_str() {
        "failed" => ("major", "This step failed and the run stopped.".to_owned()),
        "pending" if stage.handler == "human" => {
            ("minor", "Waiting on a person to answer.".to_owned())
        }
        "succeeded" => (
            "",
            format!("Finished in {}.", optional_duration(stage.wall_time_ms)),
        ),
        _ => ("", stage_status_label(&stage.status).to_owned()),
    }
}

fn stage_status_label(status: &str) -> &'static str {
    match status {
        "running" => "Running",
        "retrying" => "Retrying",
        "succeeded" => "Succeeded",
        "partially_succeeded" => "Partial",
        "failed" => "Failed",
        "skipped" => "Skipped",
        "cancelled" => "Cancelled",
        _ => "Pending",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(status: &str, archived: bool) -> Run {
        serde_json::from_value(json!({
            "id": "run",
            "lifecycle": {"status": {"kind": status}, "archived": archived},
            "timestamps": {
                "created_at": "2027-01-01T00:00:00Z",
                "started_at": "2027-01-01T00:00:00Z",
                "completed_at": "2027-01-01T00:01:00Z"
            }
        }))
        .unwrap()
    }

    #[test]
    fn archived_terminal_runs_keep_their_actual_status() {
        assert_eq!(run("failed", true).phase(), Phase::Failed);
        assert_eq!(run("dead", true).phase(), Phase::Failed);
        assert_eq!(run("succeeded", true).phase(), Phase::Complete);
        assert_eq!(run("running", true).phase(), Phase::Running);
    }

    #[test]
    fn duration_uses_completion_for_terminal_and_now_for_in_flight() {
        assert_eq!(
            run_duration_at(&run("failed", true), 9_000_000),
            Some(60_000)
        );
        let running = run("running", false);
        let started_at = running
            .timestamps
            .started_at
            .as_deref()
            .and_then(timestamp_millis)
            .unwrap_or_default();
        assert_eq!(
            run_duration_at(&running, started_at + 90_000),
            Some(90_000)
        );
        let mut timed = run("dead", true);
        timed.timing = Some(Timing {
            wall_time_ms: Some(1234),
            ..Timing::default()
        });
        assert_eq!(run_duration_at(&timed, 90_000), Some(1234));
    }

    #[test]
    fn nullable_usage_fields_decode_null_as_unknown() {
        let usage: Usage = serde_json::from_value(json!({
            "tokens": {
                "input": null,
                "output": 12,
                "reasoning": null,
                "cache_read": null,
                "cache_write": null,
                "long_cache_write": null
            },
            "cost": null
        }))
        .unwrap();
        assert_eq!(usage.tokens.input, None);
        assert_eq!(usage.tokens.output, Some(12));
        assert_eq!(usage.tokens.reasoning, None);
        assert_eq!(usage.tokens.cache_read, None);
        assert_eq!(usage.tokens.cache_write, None);
        assert_eq!(usage.tokens.long_cache_write, None);
        assert_eq!(tokens(&usage), "unknown / 12");
        let timing: Timing = serde_json::from_value(json!({
            "wall_time_ms": null,
            "inference_time_ms": null,
            "tool_time_ms": null,
            "active_time_ms": null
        }))
        .unwrap();
        assert_eq!(timing.wall_time_ms, None);
        assert_eq!(timing.inference_time_ms, None);
        assert_eq!(timing.tool_time_ms, None);
        assert_eq!(timing.active_time_ms, None);
        assert_eq!(optional_duration(timing.wall_time_ms), "unknown");
    }

    #[test]
    fn null_timing_fields_decode_as_unavailable() {
        let usage: RunUsage = serde_json::from_value(json!({
            "stages": [{
                "stage": {"id": "queued", "name": "Queued"},
                "timing": {
                    "wall_time_ms": null,
                    "inference_time_ms": null,
                    "tool_time_ms": null,
                    "active_time_ms": null
                }
            }],
            "totals": {"timing": {"wall_time_ms": null}},
            "by_model": []
        }))
        .unwrap();
        assert_eq!(usage.totals.timing.wall_time_ms, None);
        assert_eq!(usage.stages[0].timing.inference_time_ms, None);
        assert_eq!(usage.stages[0].timing.tool_time_ms, None);
        assert_eq!(usage.stages[0].timing.active_time_ms, None);
        assert_eq!(timing_duration(usage.totals.timing.wall_time_ms), "—");
        assert_eq!(timing_duration(Some(1_500)), "1s");

        let queued: Run = serde_json::from_value(json!({
            "id": "run",
            "lifecycle": {"status": {"kind": "queued"}},
            "timing": {"wall_time_ms": null, "inference_time_ms": null}
        }))
        .unwrap();
        assert_eq!(queued.timing.unwrap().wall_time_ms, None);
    }

    #[test]
    fn timestamps_normalize_offsets_and_preserve_invalid_values() {
        assert_eq!(
            display_timestamp("2027-01-01T01:00:00+01:00"),
            "2027-01-01 00:00:00 UTC"
        );
        assert_eq!(display_timestamp("not-a-time"), "not-a-time");
    }
}
