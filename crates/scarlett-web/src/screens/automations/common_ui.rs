use dioxus::prelude::*;
use wasm_bindgen::JsCast;

use super::api::{Automation, RequestError, Schedule};
use super::common::format_timestamp;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteMetadata {
    pub path: &'static str,
    pub title: &'static str,
    pub navigation_group: Option<&'static str>,
}

pub const ROUTES: [RouteMetadata; 7] = [
    RouteMetadata {
        path: "/factories/:project_id/automations",
        title: "Automations",
        navigation_group: Some("Run"),
    },
    RouteMetadata {
        path: "/factories/:project_id/automations/new",
        title: "New automation",
        navigation_group: None,
    },
    RouteMetadata {
        path: "/factories/:project_id/automations/:id/edit",
        title: "Edit automation",
        navigation_group: None,
    },
    RouteMetadata {
        path: "/factories/:project_id/automations/:id",
        title: "Automation detail",
        navigation_group: None,
    },
    RouteMetadata {
        path: "/factories/:project_id/schedules",
        title: "Schedules",
        navigation_group: Some("Run"),
    },
    RouteMetadata {
        path: "/factories/:project_id/schedules/:schedule_id",
        title: "Schedule detail",
        navigation_group: None,
    },
    RouteMetadata {
        path: "/factories/:project_id/workflows/:workflow_id/schedules",
        title: "Workflow schedules",
        navigation_group: None,
    },
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct S8Registration {
    pub routes: &'static [RouteMetadata],
}

pub fn registration() -> S8Registration {
    S8Registration { routes: &ROUTES }
}

pub fn automations_path(project_id: &str) -> String {
    format!("/factories/{}/automations", super::api::encode(project_id))
}

pub fn automation_path(project_id: &str, id: &str) -> String {
    format!(
        "{}/{}",
        automations_path(project_id),
        super::api::encode(id)
    )
}

pub fn schedules_path(project_id: &str) -> String {
    format!("/factories/{}/schedules", super::api::encode(project_id))
}

pub fn schedule_path(project_id: &str, id: &str) -> String {
    format!("{}/{}", schedules_path(project_id), super::api::encode(id))
}

pub fn workflow_run_path(workflow_id: &str, run_id: &str) -> String {
    format!(
        "/workflows/{}/runs/{}",
        super::api::encode(workflow_id),
        super::api::encode(run_id)
    )
}

pub fn workflow_path(workflow_id: &str) -> String {
    format!("/workflows/{}", super::api::encode(workflow_id))
}

pub fn run_path(project_id: &str, run_id: &str) -> String {
    crate::routes::Route::RunDetail {
        project_id: project_id.to_owned(),
        run_id: run_id.to_owned(),
        query: String::new(),
    }
    .to_string()
}

pub fn navigate(path: String) {
    use_navigator().push(path);
}

pub fn current_query() -> super::common::QueryParams {
    dioxus::router::try_router()
        .map(|router| super::common::QueryParams::from_location(&router.full_route_string()))
        .unwrap_or_default()
}

pub fn replace_query(
    path: String,
    query: &super::common::QueryParams,
    changes: &[(&str, Option<String>)],
) {
    let query = query.update(changes);
    use_navigator().replace(super::common::with_query(&path, &query));
}

#[component]
pub fn Breadcrumbs(
    project_id: String,
    section: String,
    section_path: String,
    current: String,
) -> Element {
    rsx! {
        nav { class: "automations-breadcrumbs", aria_label: "Breadcrumb",
            Link { to: NavigationTarget::Internal(section_path), "{section}" }
            span { aria_hidden: "true", " › " }
            span { "{current}" }
        }
    }
}

#[component]
pub fn Loading(message: String) -> Element {
    rsx! { p { class: "automations-loading", role: "status", "{message}" } }
}

#[component]
pub fn ErrorState(title: String, message: String, on_retry: EventHandler<()>) -> Element {
    rsx! {
        section { class: "automations-error", role: "alert",
            h2 { "{title}" }
            p { "{message}" }
            button { r#type: "button", onclick: move |_| on_retry.call(()), "Retry" }
        }
    }
}

pub fn request_error(error: &RequestError, fallback: &str) -> String {
    if error.message.trim().is_empty() {
        fallback.to_owned()
    } else {
        error.message.clone()
    }
}

pub fn access_error(error: &RequestError) -> Option<Element> {
    match error.status {
        Some(401) => Some(rsx! { AccessError {} }),
        Some(403) => Some(
            rsx! { section { role: "alert", h1 { "Forbidden" } p { "You do not have permission to access this page." } } },
        ),
        _ => None,
    }
}

#[component]
fn AccessError() -> Element {
    let return_to = dioxus::router::try_router()
        .map(|router| router.full_route_string())
        .unwrap_or_default();
    let return_to = return_to
        .strip_prefix("/dioxus")
        .unwrap_or(&return_to)
        .to_owned();
    rsx! {
        section { role: "alert",
            h1 { "Not signed in" }
            p { "Sign in to continue." }
            Link { to: crate::routes::Route::Signin { returnTo: Some(return_to) }, "Sign in" }
        }
    }
}

#[component]
pub fn Toast(message: String, error: bool, on_dismiss: EventHandler<()>) -> Element {
    rsx! {
        div { class: if error { "automations-toast automations-toast-error" } else { "automations-toast" }, role: if error { "alert" } else { "status" },
            span { "{message}" }
            button { r#type: "button", aria_label: "Dismiss notification", onclick: move |_| on_dismiss.call(()), "×" }
        }
    }
}

#[component]
pub fn ConfirmDialog(
    title: String,
    description: String,
    confirm_label: String,
    pending_label: String,
    pending: bool,
    on_confirm: EventHandler<()>,
    on_cancel: EventHandler<()>,
) -> Element {
    let mut dialog = use_signal(|| None::<web_sys::HtmlDialogElement>);
    let mut close = move || {
        if let Some(element) = dialog.write().take() {
            element.close();
        }
        on_cancel.call(());
    };
    rsx! {
        dialog {
            class: "automations-dialog",
            aria_label: "{title}",
            onmounted: move |event: MountedEvent| {
                if let Some(element) = event.downcast::<web_sys::Element>()
                    .and_then(|node| node.dyn_ref::<web_sys::HtmlDialogElement>())
                    && element.show_modal().is_ok()
                {
                    dialog.set(Some(element.clone()));
                }
            },
            oncancel: move |event| { event.prevent_default(); if !pending { close(); } },
            div {
                h2 { "{title}" }
                p { "{description}" }
                div { class: "automations-dialog-actions",
                    button { r#type: "button", disabled: pending, onclick: move |_| close(), "Cancel" }
                    button { r#type: "button", disabled: pending, onclick: move |_| on_confirm.call(()),
                        if pending { "{pending_label}" } else { "{confirm_label}" }
                    }
                }
            }
        }
    }
}

#[component]
pub fn ScheduleStatus(status: String) -> Element {
    rsx! { span { class: "automations-status", "data-status": "{status}", span { aria_hidden: "true", "● " } "{status}" } }
}

pub fn schedule_cron(schedule: &Schedule) -> String {
    schedule
        .cron
        .as_deref()
        .filter(|cron| !cron.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            schedule
                .run_at
                .map(|run_at| format!("once @ {}", format_timestamp(run_at)))
                .unwrap_or_else(|| "—".to_owned())
        })
}

pub fn schedule_kind(schedule: &Schedule) -> &'static str {
    schedule
        .cron
        .as_deref()
        .is_some_and(|cron| !cron.trim().is_empty())
        .then_some("Cron")
        .unwrap_or("Runs at")
}

pub fn automation_run_disabled(automation: &Automation) -> Option<&'static str> {
    if automation.environment_id.is_none() {
        Some("Select an environment before running this automation")
    } else if !automation.api_enabled() {
        Some("Enable the API trigger to run it")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_cron_uses_one_time_schedule_text() {
        let schedule: Schedule = serde_json::from_value(serde_json::json!({
            "id": "once", "workflowId": "deploy", "cron": "",
            "status": "active", "nextFireAt": 1000
        }))
        .unwrap();
        assert_eq!(schedule_kind(&schedule), "Runs at");
        assert_eq!(schedule_cron(&schedule), "—");
        let recurring = Schedule {
            cron: Some("0 9 * * *".to_owned()),
            ..schedule
        };
        assert_eq!(schedule_kind(&recurring), "Cron");
        assert_eq!(schedule_cron(&recurring), "0 9 * * *");
    }

    #[test]
    fn registration_exposes_all_seven_plain_routes() {
        let registration = registration();
        assert_eq!(registration.routes.len(), 7);
        assert_eq!(
            registration.routes[0].path,
            "/factories/:project_id/automations"
        );
        assert_eq!(
            registration.routes[6].path,
            "/factories/:project_id/workflows/:workflow_id/schedules"
        );
        assert_eq!(
            automations_path("factory one"),
            "/factories/factory%20one/automations"
        );
        assert_eq!(
            workflow_run_path("work flow", "run/1"),
            "/workflows/work%20flow/runs/run%2F1"
        );
        assert_eq!(
            run_path("factory one", "run/1"),
            "/factories/factory%20one/runs/run%2F1"
        );
    }
}
