#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_METRICS",
        method: "GET",
        path: "/api/observability/metrics",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_LOGS",
        method: "GET",
        path: "/api/observability/logs",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_SCORES",
        method: "GET",
        path: "/api/observability/scores",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_SCORE",
        method: "POST",
        path: "/api/observability/scores",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_SCORES",
        method: "DELETE",
        path: "/api/observability/scores",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SCORE",
        method: "GET",
        path: "/api/observability/scores/:scoreId",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SCORE_AGGREGATE",
        method: "POST",
        path: "/api/observability/scores/aggregate",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SCORE_BREAKDOWN",
        method: "POST",
        path: "/api/observability/scores/breakdown",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SCORE_TIME_SERIES",
        method: "POST",
        path: "/api/observability/scores/timeseries",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SCORE_PERCENTILES",
        method: "POST",
        path: "/api/observability/scores/percentiles",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_FEEDBACK",
        method: "GET",
        path: "/api/observability/feedback",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_FEEDBACK",
        method: "GET",
        path: "/api/observability/feedback/:feedbackId",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "CREATE_FEEDBACK",
        method: "POST",
        path: "/api/observability/feedback",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "REPLACE_FEEDBACK",
        method: "PUT",
        path: "/api/observability/feedback/:feedbackId",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_FEEDBACK",
        method: "DELETE",
        path: "/api/observability/feedback",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "UPDATE_FEEDBACK_REVIEW_STATUS",
        method: "PATCH",
        path: "/api/observability/feedback/:feedbackId/review-status",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_FEEDBACK_AGGREGATE",
        method: "POST",
        path: "/api/observability/feedback/aggregate",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_FEEDBACK_BREAKDOWN",
        method: "POST",
        path: "/api/observability/feedback/breakdown",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_FEEDBACK_TIME_SERIES",
        method: "POST",
        path: "/api/observability/feedback/timeseries",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_FEEDBACK_PERCENTILES",
        method: "POST",
        path: "/api/observability/feedback/percentiles",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_AGGREGATE",
        method: "POST",
        path: "/api/observability/metrics/aggregate",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_BREAKDOWN",
        method: "POST",
        path: "/api/observability/metrics/breakdown",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_TIME_SERIES",
        method: "POST",
        path: "/api/observability/metrics/timeseries",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_PERCENTILES",
        method: "POST",
        path: "/api/observability/metrics/percentiles",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_NAMES",
        method: "GET",
        path: "/api/observability/discovery/metric-names",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_LABEL_KEYS",
        method: "GET",
        path: "/api/observability/discovery/metric-label-keys",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_METRIC_LABEL_VALUES",
        method: "GET",
        path: "/api/observability/discovery/metric-label-values",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_ENTITY_TYPES",
        method: "GET",
        path: "/api/observability/discovery/entity-types",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_ENTITY_NAMES",
        method: "GET",
        path: "/api/observability/discovery/entity-names",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SERVICE_NAMES",
        method: "GET",
        path: "/api/observability/discovery/service-names",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_ENVIRONMENTS",
        method: "GET",
        path: "/api/observability/discovery/environments",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TAGS",
        method: "GET",
        path: "/api/observability/discovery/tags",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_CAPABILITIES",
        method: "GET",
        path: "/api/observability/capabilities",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_LOG_TRANSPORTS_ROUTE",
        method: "GET",
        path: "/api/logs/transports",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_LOGS_ROUTE",
        method: "GET",
        path: "/api/logs",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_LOGS_BY_RUN_ID_ROUTE",
        method: "GET",
        path: "/api/logs/:runId",
        slice: "MA10",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    typed501_router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        Router,
        body::Body,
        http::{Method, Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::OPERATIONS;
    use crate::units::contract::{State, dispatch, find, sample_path};

    #[tokio::test]
    async fn every_contract_operation_passes_the_registry_to_its_mounted_handler()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 36);
        let app = Router::new()
            .fallback(|| async { StatusCode::IM_A_TEAPOT })
            .layer(axum::middleware::from_fn(dispatch));
        for operation in OPERATIONS {
            assert_eq!(operation.state, State::Legacy, "{}", operation.operation);
            let path = sample_path(operation.path);
            let method = Method::from_bytes(operation.method.as_bytes())?;
            assert_eq!(
                find(&method, &path).map(|found| found.operation),
                Some(operation.operation)
            );
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method)
                .uri(path)
                .body(Body::empty())?;
            assert_eq!(
                app.clone().oneshot(request).await?.status(),
                StatusCode::IM_A_TEAPOT,
                "{}",
                operation.operation
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn non_typed_contract_operations_are_left_to_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 36);
        let app = super::router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state != State::Typed501)
        {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_FOUND,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}
