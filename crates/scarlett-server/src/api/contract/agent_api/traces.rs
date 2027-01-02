#[cfg(test)]
use axum::Router;

use crate::units::contract::Operation;
#[cfg(test)]
use crate::units::contract::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_TRACES_ROUTE",
        method: "GET",
        path: "/api/observability/traces",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_TRACES_LIGHT_ROUTE",
        method: "GET",
        path: "/api/observability/traces/light",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_BRANCHES_ROUTE",
        method: "GET",
        path: "/api/observability/branches",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_BRANCH_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/branches/:spanId",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TRACE_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TRACE_LIGHT_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/light",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_SPAN_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/spans/:spanId",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TRACE_TRAJECTORY_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/trajectory",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "DELETE_TRACES_ROUTE",
        method: "POST",
        path: "/api/observability/traces/delete",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "SCORE_TRACES_ROUTE",
        method: "POST",
        path: "/api/observability/traces/score",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_SCORES_BY_SPAN_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/:spanId/scores",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "LIST_SCORES_BY_TRACE_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/scores",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TRACE_SCORE_ROUTE",
        method: "GET",
        path: "/api/observability/traces/:traceId/scores/:scoreId",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "QUERY_TRACES",
        method: "POST",
        path: "/api/observability/traces/query",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "AGGREGATE_TRACES",
        method: "POST",
        path: "/api/observability/traces/aggregate",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "AGGREGATE_SPANS",
        method: "POST",
        path: "/api/observability/spans/aggregate",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "QUERY_THREADS",
        method: "POST",
        path: "/api/observability/threads/query",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "QUERY_SPANS",
        method: "POST",
        path: "/api/observability/spans/query",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TRACE_QUERY_FIELDS",
        method: "POST",
        path: "/api/observability/traces/query/fields",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
    Operation {
        family: crate::units::contract::Family::AgentApi,
        operation: "GET_TRACE_QUERY_VALUES",
        method: "POST",
        path: "/api/observability/traces/query/values",
        slice: "MA09",
        state: crate::units::contract::State::Legacy,
        public: false,
        body_limit: 262144,
    },
];

#[cfg(test)]
pub(crate) fn router() -> Router {
    typed501_router_for(OPERATIONS)
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::contract::sample_path;

    #[tokio::test]
    async fn every_contract_operation_reaches_its_typed_slice()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 20);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::contract::State::Typed501)
        {
            let request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(operation.method)
                .uri(sample_path(operation.path))
                .body(Body::empty())?;
            let response = app.clone().oneshot(request).await?;
            assert_eq!(
                response.status(),
                StatusCode::NOT_IMPLEMENTED,
                "{} {}",
                operation.method,
                operation.path
            );
        }
        Ok(())
    }
}
