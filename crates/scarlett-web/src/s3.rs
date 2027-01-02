use dioxus::prelude::*;

use crate::{routes::Route, ui};

const RUNS: &str = "/api/v1/runs";
const RUN: &str = "/api/v1/runs/{id}";
const RUN_STATE: &str = "/api/v1/runs/{id}/state";
const RUN_SESSIONS: &str = "/api/v1/runs/{id}/sessions";
const SESSION: &str = "/api/v1/sessions/{id}";
const SESSION_EVENTS: &str = "/api/v1/sessions/{id}/events";
const SESSION_TURNS: &str = "/api/v1/sessions/{id}/turns";
const MOUNTED_RUN_UI: &str = "/api/workflows";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Screen {
    Home,
    Start,
    StartPrototype,
    ChatsNew,
    Chat,
    Ask,
    Run,
    RunAsk,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Unavailable {
    pub title: String,
    pub message: String,
    pub operations: &'static [Operation],
    pub escape: Route,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Operation {
    pub name: &'static str,
    pub slice: &'static str,
    pub method: &'static str,
    pub path: &'static str,
}

const CREATE_RUN: Operation = Operation {
    name: "createRun",
    slice: "FB03",
    method: "POST",
    path: RUNS,
};
const RETRIEVE_RUN_GRAPH: Operation = Operation {
    name: "retrieveRunGraph",
    slice: "FB03",
    method: "GET",
    path: "/api/v1/runs/{id}/graph",
};
const LIST_RUNS: Operation = Operation {
    name: "listRuns",
    slice: "FB04",
    method: "GET",
    path: RUNS,
};
const RETRIEVE_RUN: Operation = Operation {
    name: "retrieveRun",
    slice: "FB04",
    method: "GET",
    path: RUN,
};
const START_RUN: Operation = Operation {
    name: "startRun",
    slice: "FB05",
    method: "POST",
    path: "/api/v1/runs/{id}/start",
};
const RETRY_RUN: Operation = Operation {
    name: "retryRun",
    slice: "FB05",
    method: "POST",
    path: "/api/v1/runs/{id}/retry",
};
const CANCEL_RUN: Operation = Operation {
    name: "cancelRun",
    slice: "FB05",
    method: "POST",
    path: "/api/v1/runs/{id}/cancel",
};
const SUBMIT_ANSWER: Operation = Operation {
    name: "submitRunAnswer",
    slice: "FB05",
    method: "POST",
    path: "/api/v1/runs/{id}/questions/{qid}/answer",
};
const GET_RUN_STATE: Operation = Operation {
    name: "getRunState",
    slice: "FB06",
    method: "GET",
    path: RUN_STATE,
};
const LIST_RUN_STAGES: Operation = Operation {
    name: "listRunStages",
    slice: "FB06",
    method: "GET",
    path: "/api/v1/runs/{id}/stages",
};
const LIST_RUN_SESSIONS: Operation = Operation {
    name: "listRunSessions",
    slice: "FB10",
    method: "GET",
    path: RUN_SESSIONS,
};
const CREATE_RUN_SESSION: Operation = Operation {
    name: "createRunSession",
    slice: "FB10",
    method: "POST",
    path: RUN_SESSIONS,
};
const GET_SESSION: Operation = Operation {
    name: "getSession",
    slice: "FB10",
    method: "GET",
    path: SESSION,
};
const LIST_SESSION_EVENTS: Operation = Operation {
    name: "listSessionEvents",
    slice: "FB10",
    method: "GET",
    path: SESSION_EVENTS,
};
const ATTACH_SESSION_EVENTS: Operation = Operation {
    name: "attachSessionEvents",
    slice: "FB10",
    method: "GET",
    path: "/api/v1/sessions/{id}/attach",
};
const SUBMIT_SESSION_TURN: Operation = Operation {
    name: "submitSessionTurn",
    slice: "FB10",
    method: "POST",
    path: SESSION_TURNS,
};
const INTERRUPT_SESSION_TURN: Operation = Operation {
    name: "interruptSessionTurn",
    slice: "FB10",
    method: "POST",
    path: "/api/v1/sessions/{id}/turns/{turnId}/interrupt",
};
const LIST_MODELS: Operation = Operation {
    name: "listModels",
    slice: "FB14",
    method: "GET",
    path: "/api/v1/models",
};
const GET_SYSTEM_INFO: Operation = Operation {
    name: "getSystemInfo",
    slice: "FB16",
    method: "GET",
    path: "/api/v1/system/info",
};

impl Screen {
    #[cfg(test)]
    pub(super) const ALL: [Self; 8] = [
        Self::Home,
        Self::Start,
        Self::StartPrototype,
        Self::ChatsNew,
        Self::Chat,
        Self::Ask,
        Self::Run,
        Self::RunAsk,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Start => "Start",
            Self::StartPrototype => "Prototype Start",
            Self::ChatsNew => "New chat",
            Self::Chat => "Chat",
            Self::Ask => "Ask Fabro",
            Self::Run => "Run",
            Self::RunAsk => "Run chat",
        }
    }

    fn operations(self) -> &'static [Operation] {
        match self {
            Self::Home => &[
                LIST_RUNS,
                RETRIEVE_RUN,
                RETRIEVE_RUN_GRAPH,
                LIST_RUN_STAGES,
                SUBMIT_ANSWER,
                RETRY_RUN,
                CANCEL_RUN,
                GET_SYSTEM_INFO,
            ],
            Self::Start => &[LIST_RUNS, GET_RUN_STATE, CREATE_RUN, START_RUN],
            Self::StartPrototype => &[LIST_RUNS, CREATE_RUN, START_RUN],
            Self::ChatsNew => &[LIST_RUNS, LIST_RUN_SESSIONS, CREATE_RUN_SESSION],
            Self::Chat => &[
                GET_SESSION,
                LIST_SESSION_EVENTS,
                ATTACH_SESSION_EVENTS,
                SUBMIT_SESSION_TURN,
                INTERRUPT_SESSION_TURN,
                LIST_MODELS,
            ],
            Self::Ask => &[
                LIST_RUNS,
                LIST_RUN_SESSIONS,
                CREATE_RUN_SESSION,
                GET_SESSION,
                LIST_SESSION_EVENTS,
                ATTACH_SESSION_EVENTS,
                SUBMIT_SESSION_TURN,
                INTERRUPT_SESSION_TURN,
                LIST_MODELS,
            ],
            Self::Run => &[RETRIEVE_RUN, GET_RUN_STATE],
            Self::RunAsk => &[
                RETRIEVE_RUN,
                LIST_RUN_SESSIONS,
                CREATE_RUN_SESSION,
                LIST_SESSION_EVENTS,
                SUBMIT_SESSION_TURN,
            ],
        }
    }

    pub(super) fn unavailable(self, scope: &str) -> Unavailable {
        let title = if scope.is_empty() {
            format!("{} is temporarily unavailable", self.title())
        } else {
            format!("{} is temporarily unavailable ({scope})", self.title())
        };
        let operations = self.operations();
        Unavailable {
            title,
            message: format!(
                "The server routes for this screen currently return typed HTTP 501 responses from their owning slices. No local or scripted substitute is shown. Mounted run data remains available from {MOUNTED_RUN_UI}."
            ),
            operations,
            escape: Route::Workflows {
                source: None,
                workflow_id: None,
            },
        }
    }
}

#[component]
pub(super) fn UnavailableScreen(screen: Screen, #[props(default)] scope: String) -> Element {
    let unavailable = screen.unavailable(&scope);
    rsx! {
        main { class: "center", "data-testid": "s3-unavailable", "data-scope": scope,
            ui::EmptyState {
                title: unavailable.title,
                description: Some(unavailable.message),
                child: Some(rsx! {
                    div { class: "s3-unavailable-operations",
                        p { role: "status", "HTTP 501 · typed parity operation" }
                        ul {
                            for operation in unavailable.operations {
                                li { key: "{operation.name}", "data-operation": operation.name, "data-slice": operation.slice,
                                    "{operation.name} · {operation.slice} · {operation.method} {operation.path}"
                                }
                            }
                        }
                        Link { to: unavailable.escape, "Open the mounted run UI" }
                    }
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_screen_names_its_typed_501_operations_and_keeps_its_scope() {
        for screen in Screen::ALL {
            let unavailable = screen.unavailable("factory-1 / resource-7");
            assert!(unavailable.title.contains("temporarily unavailable"));
            assert!(unavailable.title.contains("factory-1 / resource-7"));
            assert!(!unavailable.operations.is_empty(), "{screen:?}");
            assert!(unavailable.message.contains("HTTP 501"));
            for operation in unavailable.operations {
                assert!(!operation.name.is_empty());
                assert!(operation.slice.starts_with("FB"));
                assert!(operation.path.starts_with('/'));
            }
        }
    }

    #[test]
    fn chat_uses_the_real_session_contract_instead_of_a_local_store() {
        let operations = Screen::Chat.operations();
        for name in [
            "getSession",
            "listSessionEvents",
            "attachSessionEvents",
            "submitSessionTurn",
            "interruptSessionTurn",
            "listModels",
        ] {
            assert!(
                operations.iter().any(|operation| operation.name == name),
                "{name}"
            );
        }
        assert!(
            !operations
                .iter()
                .any(|operation| operation.name == "createRunSession")
        );
    }

    #[test]
    fn home_includes_all_run_actions_and_system_info() {
        let operations = Screen::Home.operations();
        for name in [
            "listRuns",
            "retrieveRunGraph",
            "listRunStages",
            "submitRunAnswer",
            "retryRun",
            "cancelRun",
            "getSystemInfo",
        ] {
            assert!(
                operations.iter().any(|operation| operation.name == name),
                "{name}"
            );
        }
    }
}
