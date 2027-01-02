use dioxus::prelude::*;

mod dialog;
mod filter;
mod icon;
mod resource;
mod skeleton;
mod status;
mod table;

pub(crate) use dialog::Dialog;
pub(crate) use filter::FilterBar;
pub(crate) use icon::Icon;
pub(crate) use resource::{
    Failure, Problem, ProblemNotice, Wording, problem_notice, resource_view, resource_view_state,
};
pub(crate) use skeleton::Skeleton;
pub(crate) use status::{StatusBadge, Tone};
pub(crate) use table::{DataTable, Pager, PagerNav};

#[component]
pub(super) fn NavItem(
    to: String,
    icon: Icon,
    label: String,
    #[props(default)] active: bool,
    #[props(default)] class: &'static str,
) -> Element {
    rsx! {
        Link { to, class, aria_current: if active { "page" } else { "false" },
            {icon.draw()} "{label}"
        }
    }
}

#[component]
pub(super) fn Button(
    #[props(default)] primary: bool,
    #[props(default)] submit: bool,
    #[props(default)] disabled: bool,
    icon: Option<Icon>,
    test_id: Option<&'static str>,
    expanded: Option<bool>,
    onclick: Option<EventHandler<MouseEvent>>,
    children: Element,
) -> Element {
    rsx! {
        button {
            class: if primary { "action primary" } else { "action" },
            r#type: if submit { "submit" } else { "button" },
            disabled,
            "data-testid": test_id,
            aria_expanded: expanded.map(|value| value.to_string()),
            onclick: move |event| if let Some(handler) = onclick { handler.call(event) },
            if let Some(icon) = icon { {icon.draw()} }
            {children}
        }
    }
}

#[component]
pub(super) fn Field(id: String, label: String, children: Element) -> Element {
    rsx! {
        div { class: "field",
            label { r#for: id, "{label}" }
            {children}
        }
    }
}

#[component]
pub(super) fn Actions(children: Element) -> Element {
    rsx! { div { class: "actions", {children} } }
}

#[component]
pub(super) fn SectionHeader(title: String, children: Element) -> Element {
    rsx! { header { class: "section-header", h2 { "{title}" } {children} } }
}

#[component]
pub(super) fn Panel(
    heading: &'static str,
    #[props(default)] class: &'static str,
    children: Element,
) -> Element {
    rsx! { section { class: "panel {class}", aria_labelledby: heading, {children} } }
}

#[component]
pub(super) fn LiveStatus(connected: bool) -> Element {
    rsx! {
        span { class: "connection", role: "status", "data-live": connected.to_string(),
            if connected { "Live" } else { "Connecting…" }
        }
    }
}

#[component]
pub(crate) fn EmptyState(
    title: String,
    description: Option<String>,
    child: Option<Element>,
) -> Element {
    rsx! {
        div { class: "empty-state", "data-testid": "empty-state",
            h1 { class: "empty-state-title", "{title}" }
            if let Some(description) = description {
                p { class: "empty-state-description muted", "{description}" }
            }
            if let Some(child) = child {
                {child}
            }
        }
    }
}

#[component]
pub(crate) fn ErrorPage(title: String, message: String, child: Option<Element>) -> Element {
    rsx! {
        main { class: "error-page", "data-testid": "error-page",
            h1 { "{title}" }
            p { class: "error", role: "alert", "{message}" }
            if let Some(child) = child {
                {child}
            }
        }
    }
}

#[component]
pub(crate) fn SessionSharingPopover(share_url: String) -> Element {
    let mut open = use_signal(|| false);
    let expanded = if open() { "true" } else { "false" };
    rsx! {
        div { class: "session-sharing", "data-testid": "session-sharing",
            button {
                r#type: "button",
                class: "session-sharing-toggle",
                "data-testid": "session-sharing-toggle",
                aria_expanded: expanded,
                aria_haspopup: "true",
                onclick: move |_| open.toggle(),
                "Share"
            }
            div { class: "session-sharing-panel", "data-testid": "session-sharing-panel", hidden: !open(),
                if open() {
                    p { "Share this session" }
                    input {
                        r#type: "text",
                        class: "session-sharing-url",
                        "data-testid": "session-sharing-url",
                        readonly: true,
                        value: "{share_url}"
                    }
                }
            }
        }
    }
}

pub(crate) fn parse_workflow_input(input: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(input).map_err(|error| format!("Invalid JSON input: {error}"))
}

pub(crate) fn form_text(event: &FormEvent, name: &str) -> Option<String> {
    match event.get_first(name)? {
        FormValue::Text(value) => Some(value),
        FormValue::File(_) => None,
    }
}
