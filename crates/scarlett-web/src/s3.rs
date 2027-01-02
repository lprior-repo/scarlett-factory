//! Honest gate for the UI-S3 Home / Start / Chat screens.
//!
//! The screens were designed against a JSON:API surface that this server does
//! not mount. Under `/api/v1` the server serves only `/responses` and
//! `/conversations` (`crates/scarlett-server/src/api/factory-scarlett-api-auth.rs`,
//! `v1_routes`), and flow runs live at `/api/flow/{project}/runs` with a
//! different, source-based contract. There is no run-scoped session, turn or
//! event-stream endpoint anywhere in the router, so none of these screens can
//! be wired to real data without inventing server routes.
//!
//! Each deep link therefore renders [`NotMounted`], which names the endpoints
//! the screen would need and points at the mounted run UI in `workflow_runs`.
//! No signal, resource, client or local-storage restore path survives here:
//! a gated screen cannot navigate on stale props, restore a fictional chat or
//! race a fetch it never starts.

use dioxus::prelude::*;

use crate::{Route, ui};

const RUNS: &str = "/api/v1/runs";
const RUN: &str = "/api/v1/runs/{run_id}";
const RUN_STATE: &str = "/api/v1/runs/{run_id}/state";
const RUN_SESSIONS: &str = "/api/v1/runs/{run_id}/sessions";
const SESSION: &str = "/api/v1/sessions/{session_id}";
const SESSION_EVENTS: &str = "/api/v1/sessions/{session_id}/events";
const SESSION_TURNS: &str = "/api/v1/sessions/{session_id}/turns";
const MOUNTED_RUN_UI: &str = "/api/flow/{project}/runs and /api/workflows";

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
pub(super) struct Notice {
    pub title: String,
    pub message: String,
    pub endpoints: &'static [&'static str],
    pub escape: Route,
}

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

    fn endpoints(self) -> &'static [&'static str] {
        match self {
            Self::Home => &[RUNS, RUN, RUN_STATE],
            Self::Start => &[RUNS, RUN_STATE],
            Self::StartPrototype => &[RUNS],
            Self::ChatsNew => &[RUNS, RUN_SESSIONS],
            Self::Chat => &[SESSION, SESSION_EVENTS, SESSION_TURNS],
            Self::Ask => &[RUNS, RUN_SESSIONS, SESSION, SESSION_EVENTS, SESSION_TURNS],
            Self::Run => &[RUN, RUN_STATE],
            Self::RunAsk => &[RUN, RUN_SESSIONS, SESSION_EVENTS, SESSION_TURNS],
        }
    }

    pub(super) fn notice(self, scope: &str) -> Notice {
        let title = if scope.is_empty() {
            format!("{} is not mounted", self.title())
        } else {
            format!("{} is not mounted ({scope})", self.title())
        };
        let endpoints = self.endpoints();
        Notice {
            title,
            message: format!(
                "This screen needs {}, which this server does not serve. \
                 Mounted run data is available from {}.",
                endpoints.join(", "),
                MOUNTED_RUN_UI
            ),
            endpoints,
            escape: Route::Workflows {},
        }
    }
}

#[component]
pub(super) fn NotMounted(screen: Screen, #[props(default)] scope: String) -> Element {
    let notice = screen.notice(&scope);
    rsx! {
        main { class: "center",
            ui::EmptyState {
                title: notice.title,
                description: Some(notice.message),
                child: Some(rsx! {
                    Link { to: notice.escape, "Open the mounted run UI" }
                }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_screen_is_labelled_and_names_each_endpoint_it_needs() {
        for screen in Screen::ALL {
            let notice = screen.notice("");
            assert!(!notice.title.is_empty(), "{screen:?} has no title");
            assert!(!notice.endpoints.is_empty(), "{screen:?} names no endpoint");
            assert!(notice.title.contains("not mounted"), "{screen:?} is not labelled");
            for endpoint in notice.endpoints {
                assert!(endpoint.starts_with("/api/"), "{endpoint} is not a server path");
                assert!(
                    notice.message.contains(endpoint),
                    "{screen:?} message omits {endpoint}"
                );
            }
            assert!(notice.message.contains(MOUNTED_RUN_UI));
        }
    }

    #[test]
    fn the_notice_keeps_the_requested_scope_and_points_at_mounted_data() {
        let notice = Screen::Chat.notice("factory-1 / chat 7");
        assert_eq!(notice.title, "Chat is not mounted (factory-1 / chat 7)");
        assert_eq!(notice.escape, Route::Workflows {});
        assert_eq!(Screen::Run.notice("").title, "Run is not mounted");
        assert!(MOUNTED_RUN_UI.contains("/api/flow/{project}/runs"));
        assert!(MOUNTED_RUN_UI.contains("/api/workflows"));
        assert!(!MOUNTED_RUN_UI.contains("/api/v1/runs"));
    }

    #[test]
    fn screens_have_distinct_titles_and_endpoint_lists() {
        for (index, screen) in Screen::ALL.iter().enumerate() {
            for other in &Screen::ALL[index + 1..] {
                assert_ne!(screen.title(), other.title());
                assert_ne!(screen.endpoints(), other.endpoints());
            }
        }
    }
}
