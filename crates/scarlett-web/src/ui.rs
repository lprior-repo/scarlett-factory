use dioxus::prelude::*;

use crate::routes::Route;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Icon {
    Menu,
    Factory,
    Switch,
    Work,
    Attention,
    Operations,
    Audit,
    Calendar,
    Fleet,
    Add,
    Routing,
    Sliders,
    Book,
    Data,
    Workflow,
    Agent,
    Settings,
    Sessions,
    Search,
    List,
    Intake,
    Plan,
    Build,
    Review,
    Done,
    Cancel,
    Item,
    Refresh,
}

impl Icon {
    pub(super) fn draw(self) -> Element {
        let path = match self {
            Self::Menu => "M3 6h18M3 12h18M3 18h18",
            Self::Factory => "M3 21V4h10v17M13 10h8v11H3M7 8h2M7 12h2M7 16h2",
            Self::Switch => "M8 9l4-4 4 4M8 15l4 4 4-4",
            Self::Work => "M3 4h18v16H3zM9 4v16M15 4v16",
            Self::Attention => "M5 10a7 7 0 0 1 14 0v4l2 3H3l2-3zM10 21h4",
            Self::Operations => "M2 12h5l3-9 4 18 3-9h5",
            Self::Audit => "M3 4v6h6M3 10a9 9 0 1 1 1 7M12 7v5l3 2",
            Self::Calendar => "M3 5h18v16H3zM3 10h18M8 3v4M16 3v4",
            Self::Fleet => "M3 4h18v6H3zM3 14h18v6H3zM7 7h1M7 17h1",
            Self::Add => "M12 4v16M4 12h16",
            Self::Routing => "M5 20v-5a5 5 0 0 1 5-5h9m-4-4 4 4-4 4M5 4v4",
            Self::Sliders => "M3 7h4m6 0h8M3 17h9m6 0h3M7 4h6v6H7zM12 14h6v6h-6z",
            Self::Book => "M12 6Q7 3 2 5v14q5-2 10 1 5-3 10-1V5q-5-2-10 1v14",
            Self::Data => {
                "M4 6a8 3 0 1 0 16 0 8 3 0 1 0-16 0v12a8 3 0 0 0 16 0V6M4 12a8 3 0 0 0 16 0"
            }
            Self::Workflow => "M3 3h7v7H3zM14 14h7v7h-7zM6 10v7h8",
            Self::Agent => "M4 7h16v13H4zM12 3v4M9 12v2M15 12v2M2 12h2m16 0h2",
            Self::Settings => "M12 2l9 5v10l-9 5-9-5V7zM8 12a4 4 0 1 0 8 0 4 4 0 1 0-8 0",
            Self::Sessions => "M3 4h18v13H9l-6 4z",
            Self::Search => "M17 10a7 7 0 1 0-14 0 7 7 0 1 0 14 0M15 15l6 6",
            Self::List => "M3 5h1m4 0h13M3 12h1m4 0h13M3 19h1m4 0h13",
            Self::Intake => "M3 13l4-9h10l4 9v7H3zM3 13h5l2 3h4l2-3h5",
            Self::Plan => "M8 5H4v16h16V5h-4M8 3h8v5H8zM8 12h8M8 16h5",
            Self::Build => "M14 2 4 14h7l-1 8 10-13h-7z",
            Self::Review => "M2 12q10-16 20 0-10 16-20 0M9 12a3 3 0 1 0 6 0 3 3 0 1 0-6 0",
            Self::Done => "M4 12l5 5L20 6",
            Self::Cancel => "M6 6l12 12M6 18 18 6",
            Self::Item => "M5 3h10l4 4v14H5zM14 3v5h5M9 12h6M9 16h4",
            Self::Refresh => "M21 4v6h-6m6 0a9 9 0 1 0-1 7",
        };
        rsx! {
            svg {
                class: "icon", view_box: "0 0 24 24", fill: "none", stroke: "currentColor",
                stroke_width: "1.8", stroke_linecap: "round", stroke_linejoin: "round",
                "aria-hidden": "true",
                path { d: path }
            }
        }
    }
}

#[component]
pub(super) fn NavItem(
    to: Route,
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
