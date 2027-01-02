#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_WORKFLOWS_ROUTE",
        method: "GET",
        path: "/api/workflows",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_WORKFLOW_RUN_COUNTS_ROUTE",
        method: "GET",
        path: "/api/workflows/run-counts",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_WORKFLOW_BY_ID_ROUTE",
        method: "GET",
        path: "/api/workflows/:workflowId",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_WORKFLOW_RUNS_ROUTE",
        method: "GET",
        path: "/api/workflows/:workflowId/runs",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_WORKFLOW_RUN_BY_ID_ROUTE",
        method: "GET",
        path: "/api/workflows/:workflowId/runs/:runId",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_WORKFLOW_RUN_BY_ID_ROUTE",
        method: "DELETE",
        path: "/api/workflows/:workflowId/runs/:runId",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CREATE_WORKFLOW_RUN_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/create-run",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/stream",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_STREAM_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/resume-stream",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "START_ASYNC_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/start-async",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "START_WORKFLOW_RUN_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/start",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "OBSERVE_STREAM_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/observe",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_ASYNC_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/resume-async",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_NO_WAIT_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/resume-no-wait",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/resume",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CANCEL_WORKFLOW_RUN_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/runs/:runId/cancel",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TIME_TRAVEL_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/time-travel",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TIME_TRAVEL_ASYNC_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/time-travel-async",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "TIME_TRAVEL_STREAM_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/time-travel-stream",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESTART_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/restart",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESTART_ASYNC_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/restart-async",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESTART_ALL_ACTIVE_WORKFLOW_RUNS_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/restart-all-active-workflow-runs",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESTART_ALL_ACTIVE_WORKFLOW_RUNS_ASYNC_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/restart-all-active-workflow-runs-async",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "EXECUTE_WORKFLOW_STEP_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/runs/:runId/steps/execute",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RECEIVE_WORKFLOW_EVENT_ROUTE",
        method: "POST",
        path: "/api/workflows/events",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "STREAM_LEGACY_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/stream-legacy",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "OBSERVE_STREAM_LEGACY_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/workflows/:workflowId/observe-stream-legacy",
        slice: "MA04",
        state: crate::units::parity::State::Typed501,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_DYNAMIC_WORKFLOWS_ROUTE",
        method: "GET",
        path: "/api/stored/workflows",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPSERT_DYNAMIC_WORKFLOW_ROUTE",
        method: "POST",
        path: "/api/stored/workflows",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_DYNAMIC_WORKFLOW_ROUTE",
        method: "GET",
        path: "/api/stored/workflows/:dynamicWorkflowId",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_DYNAMIC_WORKFLOW_ROUTE",
        method: "DELETE",
        path: "/api/stored/workflows/:dynamicWorkflowId",
        slice: "MA04",
        state: crate::units::parity::State::Legacy,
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
        body::Body,
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;

    use super::{OPERATIONS, router};
    use crate::units::parity::sample_path;

    #[tokio::test]
    async fn every_ma04_operation_reaches_its_typed_slice() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(OPERATIONS.len(), 31);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state == crate::units::parity::State::Typed501)
        {
            let request = Request::builder()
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
