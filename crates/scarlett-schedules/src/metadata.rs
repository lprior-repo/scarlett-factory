use crate::ports::{
    DELETE_SCHEDULES, EXECUTE_BACKGROUND_TASKS, EXECUTE_SCHEDULES, READ_BACKGROUND_TASKS,
    READ_SCHEDULES, WRITE_SCHEDULES,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteMetadata {
    pub method: &'static str,
    pub path: &'static str,
    pub permission: &'static str,
}

pub const ROUTES: [RouteMetadata; 13] = [
    RouteMetadata {
        method: "GET",
        path: "/api/background-tasks/stream",
        permission: READ_BACKGROUND_TASKS,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/background-tasks",
        permission: READ_BACKGROUND_TASKS,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/background-tasks/:backgroundTaskId",
        permission: READ_BACKGROUND_TASKS,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/background-tasks/:backgroundTaskId/resume",
        permission: EXECUTE_BACKGROUND_TASKS,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/schedules",
        permission: READ_SCHEDULES,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/schedules",
        permission: WRITE_SCHEDULES,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/schedules/:scheduleId",
        permission: READ_SCHEDULES,
    },
    RouteMetadata {
        method: "PATCH",
        path: "/api/schedules/:scheduleId",
        permission: WRITE_SCHEDULES,
    },
    RouteMetadata {
        method: "DELETE",
        path: "/api/schedules/:scheduleId",
        permission: DELETE_SCHEDULES,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/schedules/:scheduleId/pause",
        permission: WRITE_SCHEDULES,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/schedules/:scheduleId/resume",
        permission: EXECUTE_SCHEDULES,
    },
    RouteMetadata {
        method: "POST",
        path: "/api/schedules/:scheduleId/run",
        permission: EXECUTE_SCHEDULES,
    },
    RouteMetadata {
        method: "GET",
        path: "/api/schedules/:scheduleId/triggers",
        permission: READ_SCHEDULES,
    },
];

pub fn routes() -> &'static [RouteMetadata; 13] {
    &ROUTES
}
