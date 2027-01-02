#[cfg(test)]
use axum::Router;

use crate::units::parity::Operation;
#[cfg(test)]
use crate::units::parity::typed501_router_for;

pub(crate) const OPERATIONS: &[Operation] = &[
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "BACKGROUND_TASK_STREAM_ROUTE",
        method: "GET",
        path: "/api/background-tasks/stream",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_BACKGROUND_TASKS_ROUTE",
        method: "GET",
        path: "/api/background-tasks",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_BACKGROUND_TASK_ROUTE",
        method: "GET",
        path: "/api/background-tasks/:backgroundTaskId",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_BACKGROUND_TASK_ROUTE",
        method: "POST",
        path: "/api/background-tasks/:backgroundTaskId/resume",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_SCHEDULES_ROUTE",
        method: "GET",
        path: "/api/schedules",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "GET_SCHEDULE_ROUTE",
        method: "GET",
        path: "/api/schedules/:scheduleId",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "CREATE_SCHEDULE_ROUTE",
        method: "POST",
        path: "/api/schedules",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "UPDATE_SCHEDULE_ROUTE",
        method: "PATCH",
        path: "/api/schedules/:scheduleId",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "DELETE_SCHEDULE_ROUTE",
        method: "DELETE",
        path: "/api/schedules/:scheduleId",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "LIST_SCHEDULE_TRIGGERS_ROUTE",
        method: "GET",
        path: "/api/schedules/:scheduleId/triggers",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "PAUSE_SCHEDULE_ROUTE",
        method: "POST",
        path: "/api/schedules/:scheduleId/pause",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RESUME_SCHEDULE_ROUTE",
        method: "POST",
        path: "/api/schedules/:scheduleId/resume",
        slice: "MA18",
        state: crate::units::parity::State::Legacy,
        public: false,
        body_limit: 4718592,
    },
    Operation {
        family: crate::units::parity::Family::Mastra,
        operation: "RUN_SCHEDULE_ROUTE",
        method: "POST",
        path: "/api/schedules/:scheduleId/run",
        slice: "MA18",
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
    async fn non_typed_ma18_operations_are_left_to_their_existing_handlers()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(OPERATIONS.len(), 13);
        let app = router();
        for operation in OPERATIONS
            .iter()
            .filter(|operation| operation.state != crate::units::parity::State::Typed501)
        {
            let request = Request::builder()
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
