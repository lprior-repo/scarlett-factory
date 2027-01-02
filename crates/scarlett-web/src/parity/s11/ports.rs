use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use super::http::HttpApi;

pub type PortFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiError {
    pub message: String,
    pub retryable: bool,
    pub outcome_unknown: bool,
    pub status: Option<u16>,
}

impl ApiError {
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: false,
            outcome_unknown: false,
            status: None,
        }
    }

    pub fn transport(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: true,
            outcome_unknown: true,
            status: None,
        }
    }

    pub fn http(status: u16, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            retryable: status == 408 || status == 429 || status >= 500,
            outcome_unknown: false,
            status: Some(status),
        }
    }

    pub fn from_gloo(error: gloo_net::Error) -> Self {
        Self::transport(format!("The request could not be completed: {error}"))
    }
}

#[derive(Deserialize)]
struct ErrorBody {
    message: Option<String>,
    error: Option<String>,
    errors: Option<Vec<ErrorDetail>>,
}

#[derive(Deserialize)]
struct ErrorDetail {
    detail: Option<String>,
    title: Option<String>,
}

pub async fn decode_response<T: for<'de> Deserialize<'de>>(
    response: gloo_net::http::Response,
) -> Result<T, ApiError> {
    let status = response.status();
    if response.ok() {
        return response.json().await.map_err(ApiError::from_gloo);
    }
    let message = decode_error_message(response, status).await;
    Err(ApiError::http(status, message))
}

pub async fn decode_error_message(response: gloo_net::http::Response, status: u16) -> String {
    let body = response.json::<ErrorBody>().await.ok();
    body.and_then(|body| {
        body.message.or(body.error).or_else(|| {
            body.errors.and_then(|errors| {
                errors
                    .into_iter()
                    .find_map(|error| error.detail.or(error.title))
            })
        })
    })
    .unwrap_or_else(|| format!("The server returned HTTP {status}"))
}

pub fn scoped(
    builder: gloo_net::http::RequestBuilder,
    project_id: &str,
) -> gloo_net::http::RequestBuilder {
    builder
        .header("accept", "application/json")
        .header("x-scarlett-project", project_id)
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ApiError {}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageMeta {
    #[serde(default)]
    pub has_more: bool,
    pub total: Option<u64>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub sql: String,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveQueryRequest {
    #[serde(skip)]
    pub id: Option<String>,
    pub name: String,
    pub sql: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub elapsed: f64,
    pub row_count: u64,
    #[serde(default)]
    pub rows_read: Option<u64>,
    #[serde(default)]
    pub bytes_read: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: String,
    pub sql: String,
    pub timestamp: String,
    pub elapsed: f64,
    pub row_count: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedQueryPage {
    pub data: Vec<SavedQuery>,
    #[serde(default)]
    pub meta: PageMeta,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HistoryPage {
    pub data: Vec<HistoryEntry>,
    #[serde(default)]
    pub meta: PageMeta,
}

pub trait InsightsApi: 'static {
    fn list_queries<'a>(
        &'a self,
        project_id: &'a str,
        limit: u32,
        offset: u32,
    ) -> PortFuture<'a, Result<SavedQueryPage, ApiError>>;
    fn get_query<'a>(
        &'a self,
        project_id: &'a str,
        id: &'a str,
    ) -> PortFuture<'a, Result<SavedQuery, ApiError>>;
    fn save_query<'a>(
        &'a self,
        project_id: &'a str,
        id: Option<&'a str>,
        request: SaveQueryRequest,
    ) -> PortFuture<'a, Result<SavedQuery, ApiError>>;
    fn delete_query<'a>(
        &'a self,
        project_id: &'a str,
        id: &'a str,
    ) -> PortFuture<'a, Result<(), ApiError>>;
    fn execute_query<'a>(
        &'a self,
        project_id: &'a str,
        sql: &'a str,
    ) -> PortFuture<'a, Result<QueryResult, ApiError>>;
    fn list_history<'a>(
        &'a self,
        project_id: &'a str,
        limit: u32,
        offset: u32,
    ) -> PortFuture<'a, Result<HistoryPage, ApiError>>;
}

#[derive(Clone)]
pub struct InsightsPort(pub Arc<dyn InsightsApi>);

impl PartialEq for InsightsPort {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl InsightsPort {
    pub fn new(api: Arc<dyn InsightsApi>) -> Self {
        Self(api)
    }

    pub async fn list(&self, project_id: &str) -> Result<SavedQueryPage, ApiError> {
        self.0.list_queries(project_id, 50, 0).await
    }

    pub async fn history(&self, project_id: &str) -> Result<HistoryPage, ApiError> {
        self.0.list_history(project_id, 50, 0).await
    }

    pub async fn save(
        &self,
        project_id: &str,
        request: SaveQueryRequest,
    ) -> Result<SavedQuery, ApiError> {
        let id = request.id.clone();
        self.0.save_query(project_id, id.as_deref(), request).await
    }

    pub async fn execute(&self, project_id: &str, sql: &str) -> Result<QueryResult, ApiError> {
        self.0.execute_query(project_id, sql).await
    }

    pub async fn delete(&self, project_id: &str, id: &str) -> Result<(), ApiError> {
        self.0.delete_query(project_id, id).await
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricFilters {
    #[serde(rename = "timestamp", skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<TimestampFilter>,
    #[serde(rename = "rootEntityType", skip_serializing_if = "Option::is_none")]
    pub root_entity_type: Option<String>,
    #[serde(rename = "rootEntityName", skip_serializing_if = "Option::is_none")]
    pub root_entity_name: Option<String>,
    #[serde(rename = "entityType", skip_serializing_if = "Option::is_none")]
    pub entity_type: Option<String>,
    #[serde(rename = "entityName", skip_serializing_if = "Option::is_none")]
    pub entity_name: Option<String>,
    #[serde(rename = "serviceName", skip_serializing_if = "Option::is_none")]
    pub service_name: Option<String>,
    #[serde(rename = "threadId", skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(rename = "resourceId", skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<String>,
    #[serde(rename = "userId", skip_serializing_if = "Option::is_none")]
    pub user_id: Option<String>,
    #[serde(rename = "organizationId", skip_serializing_if = "Option::is_none")]
    pub organization_id: Option<String>,
    #[serde(rename = "runId", skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(rename = "requestId", skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimestampFilter {
    pub start: i64,
    pub end: i64,
    #[serde(rename = "endExclusive", skip_serializing_if = "Option::is_none")]
    pub end_exclusive: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aggregation {
    Sum,
    Avg,
    Min,
    Max,
    Count,
    CountDistinct,
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Interval {
    #[serde(rename = "1m")]
    OneMinute,
    #[serde(rename = "5m")]
    FiveMinutes,
    #[serde(rename = "15m")]
    FifteenMinutes,
    #[serde(rename = "1h")]
    OneHour,
    #[serde(rename = "1d")]
    OneDay,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AggregateRequest {
    pub name: Vec<String>,
    pub aggregation: Aggregation,
    #[serde(rename = "distinctColumn", skip_serializing_if = "Option::is_none")]
    pub distinct_column: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<MetricFilters>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BreakdownRequest {
    pub name: Vec<String>,
    #[serde(rename = "groupBy")]
    pub group_by: Vec<String>,
    pub aggregation: Aggregation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<MetricFilters>,
    pub limit: u32,
    #[serde(rename = "orderDirection")]
    pub order_direction: SortDirection,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDirection {
    ASC,
    DESC,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimeSeriesRequest {
    pub name: Vec<String>,
    pub interval: Interval,
    pub aggregation: Aggregation,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<MetricFilters>,
    #[serde(rename = "groupBy", default, skip_serializing_if = "Vec::is_empty")]
    pub group_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PercentilesRequest {
    pub name: String,
    pub percentiles: Vec<f64>,
    pub interval: Interval,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<MetricFilters>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AggregateResponse {
    pub value: Option<f64>,
    #[serde(rename = "previousValue")]
    pub previous_value: Option<f64>,
    #[serde(rename = "changePercent")]
    pub change_percent: Option<f64>,
    #[serde(rename = "estimatedCost")]
    pub estimated_cost: Option<f64>,
    #[serde(rename = "costUnit")]
    pub cost_unit: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BreakdownResponse {
    #[serde(default)]
    pub groups: Vec<BreakdownGroup>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BreakdownGroup {
    pub dimensions: std::collections::BTreeMap<String, Value>,
    pub value: f64,
    #[serde(rename = "estimatedCost")]
    pub estimated_cost: Option<f64>,
    #[serde(rename = "costUnit")]
    pub cost_unit: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TimeSeriesResponse {
    #[serde(default)]
    pub series: Vec<MetricSeries>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricSeries {
    pub name: String,
    #[serde(rename = "costUnit")]
    pub cost_unit: Option<String>,
    #[serde(default)]
    pub points: Vec<MetricPoint>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricPoint {
    pub timestamp: String,
    pub value: Option<f64>,
    #[serde(rename = "estimatedCost")]
    pub estimated_cost: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PercentilesResponse {
    #[serde(default)]
    pub series: Vec<PercentileSeries>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PercentileSeries {
    pub percentile: f64,
    #[serde(default)]
    pub points: Vec<PercentilePoint>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PercentilePoint {
    pub timestamp: String,
    pub value: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageCapabilities {
    #[serde(rename = "observabilityStorageType")]
    pub observability_storage_type: Option<Value>,
    pub capabilities: Option<CapabilityFlags>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityFlags {
    pub metrics: Option<bool>,
}

impl StorageCapabilities {
    pub fn supports_metrics(&self) -> bool {
        let kind = self
            .observability_storage_type
            .as_ref()
            .and_then(Value::as_str);
        let explicit = self.capabilities.as_ref().and_then(|flags| flags.metrics);
        if kind == Some("pg") {
            // Scarlett's pg handlers are enabled by storage presence; its
            // compatibility `metrics` flag remains false and is not a gate.
            return true;
        }
        explicit.unwrap_or_else(|| {
            kind.is_some_and(|kind| {
                matches!(
                    kind,
                    "ObservabilityStorageClickhouseVNext"
                        | "ObservabilityStorageDuckDB"
                        | "ObservabilityInMemory"
                        | "ObservabilitySpanner"
                        | "ObservabilityStoragePostgresVNext"
                )
            })
        })
    }

    pub fn in_memory(&self) -> bool {
        self.observability_storage_type
            .as_ref()
            .and_then(Value::as_str)
            == Some("ObservabilityInMemory")
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Score {
    #[serde(default, alias = "scoreId")]
    pub id: String,
    #[serde(default, alias = "scorerId")]
    pub name: String,
    #[serde(default)]
    pub score: Option<f64>,
    #[serde(default, rename = "dataType")]
    pub data_type: Option<String>,
}

/// GET /api/observability/scores wraps rows in `scores` plus `pagination`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ScorePage {
    #[serde(default)]
    pub scores: Vec<Score>,
}

impl ScorePage {
    pub fn average(&self) -> Option<f64> {
        let values = self
            .scores
            .iter()
            .filter_map(|score| score.score)
            .collect::<Vec<_>>();
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    }
}

pub trait MetricsApi: 'static {
    fn capabilities<'a>(
        &'a self,
        project_id: &'a str,
    ) -> PortFuture<'a, Result<StorageCapabilities, ApiError>>;
    fn scores<'a>(&'a self, project_id: &'a str) -> PortFuture<'a, Result<ScorePage, ApiError>>;
    fn aggregate<'a>(
        &'a self,
        project_id: &'a str,
        request: AggregateRequest,
    ) -> PortFuture<'a, Result<AggregateResponse, ApiError>>;
    fn breakdown<'a>(
        &'a self,
        project_id: &'a str,
        request: BreakdownRequest,
    ) -> PortFuture<'a, Result<BreakdownResponse, ApiError>>;
    fn time_series<'a>(
        &'a self,
        project_id: &'a str,
        request: TimeSeriesRequest,
    ) -> PortFuture<'a, Result<TimeSeriesResponse, ApiError>>;
    fn percentiles<'a>(
        &'a self,
        project_id: &'a str,
        request: PercentilesRequest,
    ) -> PortFuture<'a, Result<PercentilesResponse, ApiError>>;
}

#[derive(Clone)]
pub struct MetricsPort(pub Arc<dyn MetricsApi>);

impl PartialEq for MetricsPort {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl MetricsPort {
    pub fn new(api: Arc<dyn MetricsApi>) -> Self {
        Self(api)
    }
}
