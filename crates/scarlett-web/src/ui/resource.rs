use dioxus::prelude::*;
use std::fmt::Display;

use super::Skeleton;
use crate::{api::ApiError, routes::Route, shell::ErrorNotice};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Problem {
    SignedOut,
    Forbidden,
    NotFound,
    NotConfigured,
    Failed,
}

pub(crate) trait Failure: Display {
    fn problem(&self) -> Problem;
}

impl Failure for ApiError {
    fn problem(&self) -> Problem {
        match self {
            Self::Http { status: 401, .. } => Problem::SignedOut,
            Self::Http { status: 403, .. } => Problem::Forbidden,
            Self::Http { status: 404, .. } => Problem::NotFound,
            Self::Http { status: 501, .. } => Problem::NotConfigured,
            Self::Http {
                status: 503,
                message: Some(message),
            } if message
                .to_lowercase()
                .replace('_', " ")
                .contains("not configured") =>
            {
                Problem::NotConfigured
            }
            Self::Http { .. } | Self::Transport(_) | Self::RandomId => Problem::Failed,
        }
    }
}

impl Failure for crate::screens::runs::client::ApiError {
    fn problem(&self) -> Problem {
        match self.status {
            Some(401) => Problem::SignedOut,
            Some(403) => Problem::Forbidden,
            Some(404) => Problem::NotFound,
            Some(501) => Problem::NotConfigured,
            _ => Problem::Failed,
        }
    }
}

impl Problem {
    const fn title(self) -> Option<&'static str> {
        match self {
            Self::SignedOut => Some("Sign in to continue"),
            Self::Forbidden => Some("You don't have access to this"),
            Self::NotFound => Some("Not found"),
            Self::NotConfigured => Some("Not configured on this server"),
            Self::Failed => None,
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::SignedOut => "signed-out",
            Self::Forbidden => "forbidden",
            Self::NotFound => "not-found",
            Self::NotConfigured => "not-configured",
            Self::Failed => "failed",
        }
    }
}

#[component]
pub(crate) fn ProblemNotice(
    problem: Problem,
    message: String,
    on_retry: Option<EventHandler<()>>,
) -> Element {
    let route = use_route::<Route>();
    let Some(title) = problem.title() else {
        return rsx! {
            ErrorNotice { message }
            if let Some(retry) = on_retry {
                button { r#type: "button", onclick: move |_| retry.call(()), "Retry" }
            }
        };
    };
    rsx! {
        div { class: "problem", role: "alert", "data-problem": problem.key(),
            strong { "{title}" }
            p { class: "error", "{message}" }
            if problem == Problem::SignedOut {
                Link { to: Route::Signin { returnTo: Some(route.to_string()) }, "Sign in" }
            }
            if let Some(retry) = on_retry {
                button { r#type: "button", onclick: move |_| retry.call(()), "Retry" }
            }
        }
    }
}

pub(crate) fn problem_notice(error: &impl Failure) -> Element {
    rsx! {
        ProblemNotice {
            problem: error.problem(),
            message: error.to_string(),
            on_retry: None,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Wording {
    pub(crate) loading: &'static str,
    pub(crate) failure: &'static str,
}

pub(crate) fn resource_view<T: 'static, E: Failure + 'static>(
    resource: Resource<Result<T, E>>,
    wording: Wording,
    ready: impl FnOnce(&T) -> Element,
) -> Element {
    resource_view_state(&*resource.read(), resource, wording, ready)
}

pub(crate) fn resource_view_state<T: 'static, E: Failure + 'static>(
    state: &Option<Result<T, E>>,
    mut resource: Resource<Result<T, E>>,
    wording: Wording,
    ready: impl FnOnce(&T) -> Element,
) -> Element {
    if matches!(resource.state()(), UseResourceState::Pending) {
        return rsx! { Skeleton { label: wording.loading } };
    }
    match state {
        None => rsx! { Skeleton { label: wording.loading } },
        Some(Err(error)) => rsx! {
            ProblemNotice {
                problem: error.problem(),
                message: format!("{}: {error}", wording.failure),
                on_retry: Some(EventHandler::new(move |()| resource.restart())),
            }
        },
        Some(Ok(value)) => ready(value),
    }
}

#[cfg(test)]
mod tests {
    use super::{Failure, Problem};
    use crate::api::ApiError;

    fn http(status: u16, message: Option<&str>) -> ApiError {
        ApiError::Http {
            status,
            message: message.map(str::to_owned),
        }
    }

    #[test]
    fn http_failures_map_to_the_state_the_user_can_act_on() {
        assert_eq!(http(401, None).problem(), Problem::SignedOut);
        assert_eq!(http(403, Some("no")).problem(), Problem::Forbidden);
        assert_eq!(http(404, None).problem(), Problem::NotFound);
        assert_eq!(http(501, None).problem(), Problem::NotConfigured);
        assert_eq!(
            http(503, Some("Store is not_configured")).problem(),
            Problem::NotConfigured
        );
        assert_eq!(http(503, Some("overloaded")).problem(), Problem::Failed);
        assert_eq!(http(500, None).problem(), Problem::Failed);
    }
}
