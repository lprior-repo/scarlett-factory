use dioxus::prelude::*;

use super::{AccessContext, ClientError, api::ClientFuture};

#[derive(Clone, Debug, PartialEq)]
pub enum Remote<T> {
    Loading,
    Ready(T),
    Failed {
        error: ClientError,
        retained: Option<T>,
    },
}

impl<T> Remote<T> {
    pub fn data(&self) -> Option<&T> {
        match self {
            Self::Ready(data) => Some(data),
            Self::Failed {
                retained: Some(data),
                ..
            } => Some(data),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&ClientError> {
        match self {
            Self::Failed { error, .. } => Some(error),
            _ => None,
        }
    }
}

pub fn use_remote<T: Clone + 'static>(
    retry: Signal<u64>,
    load: impl Fn() -> ClientFuture<'static, Result<T, ClientError>> + 'static,
) -> Remote<T> {
    let resource = use_resource(move || {
        retry();
        load()
    });
    let mut retained = use_signal(|| None::<T>);
    use_effect(move || {
        if let Some(Ok(value)) = &*resource.read() {
            retained.set(Some(value.clone()));
        }
    });
    if *resource.state().read() == UseResourceState::Pending {
        return Remote::Loading;
    }
    match &*resource.read() {
        Some(Ok(value)) => Remote::Ready(value.clone()),
        Some(Err(error)) => Remote::Failed {
            error: error.clone(),
            retained: retained.peek().clone(),
        },
        None => retained
            .peek()
            .clone()
            .map(Remote::Ready)
            .unwrap_or(Remote::Loading),
    }
}

pub fn shell(
    title: &str,
    project_id: Option<&str>,
    active: Option<&str>,
    body: Element,
) -> Element {
    let project_id = project_id.unwrap_or("").to_owned();
    let index_target = if project_id.is_empty() {
        crate::Route::GlobalSettings {
            section: "platform".to_owned(),
        }
    } else {
        crate::Route::PlatformSettings {
            project_id: project_id.clone(),
        }
    };
    let active_href = active.and_then(|name| {
        super::platform::NAV_SECTIONS
            .iter()
            .flat_map(|section| section.items)
            .find(|item| item.name == name)
            .map(|item| item.href)
    });
    let select_project_id = project_id.clone();
    rsx! {
        div { class: "administration-platform-settings",
            nav { aria_label: "Settings sections",
                label { r#for: "administration-settings-section", "Settings section" }
                select {
                    id: "administration-settings-section",
                    aria_label: "Settings section",
                    value: active_href.unwrap_or("index"),
                    onchange: move |event| {
                        let selected = event.value();
                        let navigator = navigator();
                        if selected == "index" {
                            let _ = navigator.push(index_target.clone());
                            return;
                        }
                        for item in super::platform::NAV_SECTIONS.iter().flat_map(|section| section.items) {
                            if item.href == selected {
                                let _ = navigator.push(item.target(&select_project_id));
                                return;
                            }
                        }
                    },
                    option { value: "index", selected: active.is_none(), "Settings" }
                    for item in super::platform::NAV_SECTIONS.iter().flat_map(|section| section.items) {
                        option {
                            key: "{item.href}",
                            value: "{item.href}",
                            selected: active == Some(item.name),
                            "{item.name}"
                        }
                    }
                }
                ul {
                    for section in super::platform::NAV_SECTIONS {
                        li { key: "{section.key}",
                            if !section.label.is_empty() { h2 { "{section.label}" } }
                            ul {
                                for item in section.items {
                                    li { key: "{item.href}",
                                        Link {
                                            to: item.target(&project_id),
                                            aria_current: if active == Some(item.name) { "page" } else { "false" },
                                            "{item.name}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            main {
                if !project_id.is_empty() {
                    p { class: "administration-project-scope", "Project: {project_id}" }
                }
                h1 { "{title}" }
                {body}
            }
        }
    }
}

pub fn intro(description: &str) -> Element {
    rsx! { p { class: "administration-settings-intro", "{description}" } }
}

pub fn panel(title: &str, body: Element) -> Element {
    rsx! { section { class: "administration-panel", h2 { "{title}" }, div { class: "administration-panel-body", {body} } } }
}

pub fn row(title: &str, help: &str, value: Element) -> Element {
    rsx! {
        div { class: "administration-row",
            div {
                h3 { "{title}" }
                if !help.is_empty() { p { "{help}" } }
            }
            div { class: "administration-row-value", {value} }
        }
    }
}

pub fn badge(value: &str) -> Element {
    rsx! { span { class: "administration-badge", "{value}" } }
}

pub fn muted(value: &str) -> Element {
    rsx! { span { class: "administration-muted", "{value}" } }
}

pub fn skeleton() -> Element {
    rsx! { div { class: "administration-skeleton", role: "status", aria_label: "Loading", "Loading…" } }
}

pub fn error_notice(error: &ClientError, retry: EventHandler<()>, stale: bool) -> Element {
    error_notice_for(error, error.route, retry, stale)
}

pub fn error_notice_for(
    error: &ClientError,
    route: Option<&str>,
    retry: EventHandler<()>,
    stale: bool,
) -> Element {
    let message = error.message.clone();
    let state = error.state();
    let route = route.map(str::to_owned);
    let not_mounted = error.status == 404;
    rsx! {
        div { class: "administration-error", role: "alert",
            strong { "{state}" }
            if not_mounted {
                p { "This server has no route mounted for the request this screen made." }
            }
            p { "{message}" }
            if let Some(route) = route {
                p { class: "administration-mono", "Route: {route}" }
                if not_mounted {
                    p { "The route is named here so the missing mount can be implemented on the server; no data is shown in its place." }
                }
            }
            if stale { span { class: "administration-badge", "Stale" } }
            button { r#type: "button", onclick: move |_| retry.call(()), "Retry" }
        }
    }
}

pub fn access_refusal(access: &AccessContext, kind: super::ScreenKind) -> Option<Element> {
    access
        .authorize(kind)
        .err()
        .map(|refusal| refusal.render(kind))
}

pub fn meter(percent: Option<f64>, label: &str) -> Element {
    let safe = percent.map(|value| value.clamp(0.0, 100.0));
    let value = safe
        .map(|value| format!("{}%", value.round() as u64))
        .unwrap_or_else(|| "Not available".to_owned());
    let width = safe.unwrap_or(0.0);
    rsx! {
        div { class: "administration-meter",
            div { span { "{label}" }, span { "{value}" } }
            meter { min: "0", max: "100", value: "{safe.unwrap_or(0.0)}", aria_label: "{label}", "{value}" }
            div { aria_hidden: "true", style: "width: {width}%" }
        }
    }
}

#[cfg(test)]
pub fn render(element: Element) -> String {
    fn fixture(props: Element) -> Element {
        props
    }
    let mut dom = VirtualDom::new_with_props(fixture, element);
    dom.rebuild_in_place();
    let mut text = String::new();
    for id in 0..1024 {
        let Some(scope) = dom.get_scope(ScopeId(id)) else {
            break;
        };
        text.push_str(&collect_text(scope.root_node()));
    }
    text
}

#[cfg(test)]
pub(crate) fn collect_text(node: &dioxus_core::VNode) -> String {
    let mut text = String::new();
    for root in node.template.roots {
        text.push_str(&collect_static(
            root,
            &node.dynamic_nodes,
            &node.dynamic_attrs,
        ));
    }
    text
}

#[cfg(test)]
pub(crate) fn collect_attributes(attributes: &[dioxus_core::Attribute], text: &mut String) {
    for attribute in attributes {
        if let dioxus_core::AttributeValue::Text(value) = &attribute.value {
            text.push(' ');
            text.push_str(value);
            text.push(' ');
        }
    }
}

#[cfg(test)]
pub(crate) fn collect_static(
    node: &dioxus_core::TemplateNode,
    dynamics: &[dioxus_core::DynamicNode],
    attributes: &[Box<[dioxus_core::Attribute]>],
) -> String {
    use dioxus_core::{DynamicNode, TemplateNode};
    let mut text = String::new();
    match node {
        TemplateNode::Text { text: value } => text.push_str(value),
        TemplateNode::Element {
            attrs, children, ..
        } => {
            for attribute in *attrs {
                match attribute {
                    dioxus_core::TemplateAttribute::Static { value, .. } => {
                        text.push(' ');
                        text.push_str(value);
                        text.push(' ');
                    }
                    dioxus_core::TemplateAttribute::Dynamic { id } => {
                        if let Some(values) = attributes.get(*id) {
                            collect_attributes(values, &mut text);
                        }
                    }
                }
            }
            for child in *children {
                text.push_str(&collect_static(child, dynamics, attributes));
            }
        }
        TemplateNode::Dynamic { id } => match &dynamics[*id] {
            DynamicNode::Text(value) => text.push_str(&value.value),
            DynamicNode::Fragment(nodes) => {
                for node in nodes {
                    text.push_str(&collect_text(node));
                }
            }
            _ => {}
        },
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_mounted_errors_name_the_route() {
        fn fixture(error: ClientError) -> Element {
            error_notice_for(
                &error,
                Some("GET /api/v1/settings"),
                EventHandler::new(|()| {}),
                false,
            )
        }
        let mut dom =
            VirtualDom::new_with_props(fixture, ClientError::new(404, "Server returned HTTP 404"));
        dom.rebuild_in_place();
        let mut text = String::new();
        for id in 0..1024 {
            let Some(scope) = dom.get_scope(ScopeId(id)) else {
                break;
            };
            text.push_str(&collect_text(scope.root_node()));
        }
        assert!(text.contains("no route mounted"));
        assert!(text.contains("GET /api/v1/settings"));

        let mut dom = VirtualDom::new_with_props(fixture, ClientError::new(500, "bad"));
        dom.rebuild_in_place();
        let mut text = String::new();
        for id in 0..1024 {
            let Some(scope) = dom.get_scope(ScopeId(id)) else {
                break;
            };
            text.push_str(&collect_text(scope.root_node()));
        }
        assert!(!text.contains("no route mounted"));
    }

    #[test]
    fn failed_refresh_retains_last_good_data() {
        let error = ClientError::new(500, "offline");
        let remote = Remote::Failed {
            error,
            retained: Some(vec![1, 2]),
        };
        assert_eq!(remote.data(), Some(&vec![1, 2]));
        assert!(remote.error().is_some());
        assert_eq!(Remote::<Vec<i32>>::Loading.data(), None);
    }
}
