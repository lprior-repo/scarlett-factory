use std::sync::Arc;

use gloo_net::http::{Request, RequestBuilder};
use serde::de::DeserializeOwned;

use super::ports::*;

#[derive(Clone, Default)]
pub struct HttpApi {
    pub root: String,
}

impl HttpApi {
    pub fn new(root: impl Into<String>) -> Self {
        Self { root: root.into() }
    }

    fn observability(&self, operation: &str, project_id: &str) -> RequestBuilder {
        scoped(
            Request::post(&format!(
                "{}/api/observability/metrics/{operation}",
                self.root
            )),
            project_id,
        )
    }

    pub(super) async fn benchmarks(&self, project: &str)
        -> Result<scarlett_core::benchmark::Reports, ApiError> {
        let url = format!("{}/web/factory/projects/{}/metrics?view=benchmarks", self.root, urlencode(project));
        send(scoped(Request::get(&url), project), None).await
    }

    pub fn metrics_port(self) -> MetricsPort {
        MetricsPort::new(Arc::new(self))
    }

    pub fn insights_port(self) -> InsightsPort {
        InsightsPort::new(Arc::new(self))
    }
}

impl InsightsApi for HttpApi {
    fn list_queries<'a>(
        &'a self,
        project_id: &'a str,
        limit: u32,
        offset: u32,
    ) -> PortFuture<'a, Result<SavedQueryPage, ApiError>> {
        Box::pin(async move {
            let url = insights_url(&self.root, "/queries", project_id, Some((limit, offset)));
            send(scoped(Request::get(&url), project_id), None).await
        })
    }

    fn get_query<'a>(
        &'a self,
        project_id: &'a str,
        id: &'a str,
    ) -> PortFuture<'a, Result<SavedQuery, ApiError>> {
        Box::pin(async move {
            let path = format!("/queries/{}", urlencode(id));
            let url = insights_url(&self.root, &path, project_id, None);
            send(scoped(Request::get(&url), project_id), None).await
        })
    }

    fn save_query<'a>(
        &'a self,
        project_id: &'a str,
        id: Option<&'a str>,
        request: SaveQueryRequest,
    ) -> PortFuture<'a, Result<SavedQuery, ApiError>> {
        Box::pin(async move {
            let body = serde_json::to_value(request)
                .map_err(|error| ApiError::permanent(error.to_string()))?;
            let builder = match id {
                Some(id) => {
                    let path = format!("/queries/{}", urlencode(id));
                    Request::put(&insights_url(&self.root, &path, project_id, None))
                }
                None => Request::post(&insights_url(&self.root, "/queries", project_id, None)),
            };
            send(scoped(builder, project_id), Some(body)).await
        })
    }

    fn delete_query<'a>(
        &'a self,
        project_id: &'a str,
        id: &'a str,
    ) -> PortFuture<'a, Result<(), ApiError>> {
        Box::pin(async move {
            let path = format!("/queries/{}", urlencode(id));
            let url = insights_url(&self.root, &path, project_id, None);
            send_unit(scoped(Request::delete(&url), project_id)).await
        })
    }

    fn execute_query<'a>(
        &'a self,
        project_id: &'a str,
        sql: &'a str,
    ) -> PortFuture<'a, Result<QueryResult, ApiError>> {
        Box::pin(async move {
            let url = insights_url(&self.root, "/execute", project_id, None);
            let body = serde_json::json!({ "sql": sql });
            send(scoped(Request::post(&url), project_id), Some(body)).await
        })
    }

    fn list_history<'a>(
        &'a self,
        project_id: &'a str,
        limit: u32,
        offset: u32,
    ) -> PortFuture<'a, Result<HistoryPage, ApiError>> {
        Box::pin(async move {
            let url = insights_url(&self.root, "/history", project_id, Some((limit, offset)));
            send(scoped(Request::get(&url), project_id), None).await
        })
    }
}

pub fn insights_url(root: &str, path: &str, project_id: &str, page: Option<(u32, u32)>) -> String {
    let mut url = format!(
        "{}/api/v1/insights{path}?projectId={}",
        root.trim_end_matches('/'),
        urlencode(project_id)
    );
    if let Some((limit, offset)) = page {
        url.push_str(&format!(
            "&page%5Blimit%5D={limit}&page%5Boffset%5D={offset}"
        ));
    }
    url
}

fn urlencode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

async fn send<T: DeserializeOwned>(
    request: RequestBuilder,
    body: Option<serde_json::Value>,
) -> Result<T, ApiError> {
    let request = match body {
        Some(body) => request
            .header("content-type", "application/json")
            .json(&body)
            .map_err(ApiError::from_gloo)?,
        None => request.build().map_err(ApiError::from_gloo)?,
    };
    decode_response(request.send().await.map_err(ApiError::from_gloo)?).await
}

async fn send_unit(request: RequestBuilder) -> Result<(), ApiError> {
    let request = request.build().map_err(ApiError::from_gloo)?;
    let response = request.send().await.map_err(ApiError::from_gloo)?;
    let status = response.status();
    if response.ok() {
        return Ok(());
    }
    let message = super::ports::decode_error_message(response, status).await;
    Err(ApiError::http(status, message))
}

impl MetricsApi for HttpApi {
    fn capabilities<'a>(
        &'a self,
        project_id: &'a str,
    ) -> PortFuture<'a, Result<StorageCapabilities, ApiError>> {
        Box::pin(async move {
            let url = format!("{}/api/observability/capabilities", self.root);
            send(scoped(Request::get(&url), project_id), None).await
        })
    }

    fn scores<'a>(&'a self, project_id: &'a str) -> PortFuture<'a, Result<ScorePage, ApiError>> {
        Box::pin(async move {
            let url = format!("{}/api/observability/scores", self.root);
            send(scoped(Request::get(&url), project_id), None).await
        })
    }

    fn aggregate<'a>(
        &'a self,
        project_id: &'a str,
        request: AggregateRequest,
    ) -> PortFuture<'a, Result<AggregateResponse, ApiError>> {
        Box::pin(async move {
            let body = serde_json::to_value(request)
                .map_err(|error| ApiError::permanent(error.to_string()))?;
            send(self.observability("aggregate", project_id), Some(body)).await
        })
    }

    fn breakdown<'a>(
        &'a self,
        project_id: &'a str,
        request: BreakdownRequest,
    ) -> PortFuture<'a, Result<BreakdownResponse, ApiError>> {
        Box::pin(async move {
            let body = serde_json::to_value(request)
                .map_err(|error| ApiError::permanent(error.to_string()))?;
            send(self.observability("breakdown", project_id), Some(body)).await
        })
    }

    fn time_series<'a>(
        &'a self,
        project_id: &'a str,
        request: TimeSeriesRequest,
    ) -> PortFuture<'a, Result<TimeSeriesResponse, ApiError>> {
        Box::pin(async move {
            let body = serde_json::to_value(request)
                .map_err(|error| ApiError::permanent(error.to_string()))?;
            send(self.observability("timeseries", project_id), Some(body)).await
        })
    }

    fn percentiles<'a>(
        &'a self,
        project_id: &'a str,
        request: PercentilesRequest,
    ) -> PortFuture<'a, Result<PercentilesResponse, ApiError>> {
        Box::pin(async move {
            let body = serde_json::to_value(request)
                .map_err(|error| ApiError::permanent(error.to_string()))?;
            send(self.observability("percentiles", project_id), Some(body)).await
        })
    }
}
