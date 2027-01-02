use std::{rc::Rc, sync::{Arc, Mutex}};

use dioxus::prelude::*;
use dioxus::core::{AttributeValue, DynamicNode, ElementId, TemplateAttribute, TemplateNode, VNode};
use dioxus::html::{self, geometry::{ClientPoint, ElementPoint, PagePoint, ScreenPoint}, input_data::{MouseButton, MouseButtonSet}, HasMouseData, InteractionElementOffset, InteractionLocation, Modifiers, ModifiersInteraction, PointerInteraction, PlatformEventData};
use serde_json::{json, Value};
use crate::screens::agent_builder::{ClientError, RequestSpec, StreamEvent, Transport};

#[derive(Default)]
struct FixtureTransport {
    requests: Mutex<Vec<RequestSpec>>,
    failure: Option<String>,
}

impl Transport for FixtureTransport {
    fn execute(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn Future<Output = Result<Value, ClientError>>>> {
        let url = request.url.clone();
        self.requests.lock().unwrap().push(request);
        let result = if self.failure.as_ref().is_some_and(|path| url.contains(path)) {
            Err(ClientError::new(Some(503), "fixture failure"))
        } else if url == "/web/config/features" {
            Ok(json!({}))
        } else if url == "/web/factory/projects/alpha" {
            Ok(json!({"project":{"id":"alpha","name":"Alpha"}}))
        } else if url == "/web/factory/projects/alpha/boards" {
            Ok(json!({"boards":[]}))
        } else if url.starts_with("/web/factory/projects/alpha/session-rows?") {
            Ok(json!({"groups":[{"rows":[{"session":{"sessionId":"session-one","title":"Release review"},"updatedAt":"2027-01-01T10:00:00Z"}]}]}))
        } else if url == "/api/agents?partial=true" {
            Ok(json!({"writer":{"id":"writer","name":"Writer","description":"Writes reports"}}))
        } else if url == "/api/agents/writer" {
            Ok(json!({"id":"writer","name":"Writer","description":"Writes reports","model":{"name":"Example model"},"memory":{"readOnly":true}}))
        } else if url.starts_with("/api/memory/threads?") {
            Ok(json!({"threads":[{"id":"foreign","resourceId":"alpha","title":"Foreign thread","metadata":{"scarlettChat":{"agentId":"other"}}}],"hasMore":true}))
        } else if url == "/api/memory/configurations" {
            Ok(json!({"configurations":[{"agentId":"writer","options":{"lastMessages":14}}],"nextCursor":"next"}))
        } else if url.starts_with("/api/memory/configurations?") {
            Ok(json!({"configurations":[],"nextCursor":null}))
        } else if url == "/api/logs/transports" {
            Ok(json!({"transports":["main"]}))
        } else if url.starts_with("/api/logs?") {
            Ok(json!({"logs":[{"time":"now","name":"engine","msg":"entry"}],"hasMore":true}))
        } else if url.starts_with("/api/observability/traces?") {
            Ok(json!({"spans":[],"pagination":{"page":0,"perPage":20,"total":0,"hasMore":false}}))
        } else if url == "/api/system/packages" {
            Ok(json!({"observabilityEnabled":true}))
        } else if url.starts_with("/api/schedules?") {
            Ok(json!({"schedules":[]}))
        } else if url == "/api/workflows/review" {
            Ok(json!({"name":"review"}))
        } else if url == "/api/workflows/review/runs/run-1" {
            Ok(json!({"runId":"run-1","status":"success"}))
        } else if url == "/api/auth/capabilities" {
            Ok(json!({"login":{"signUp":true}}))
        } else {
            Err(ClientError::new(Some(404), format!("unexpected request: {url}")))
        };
        Box::pin(async move { result })
    }

    fn stream(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn Future<Output = Result<Vec<StreamEvent>, ClientError>>>> {
        self.requests.lock().unwrap().push(request);
        Box::pin(async { Ok(Vec::new()) })
    }
}

fn fixture(path: String) -> Element {
    crate::features::provide();
    let selected = use_signal(|| None::<String>);
    use_context_provider(|| crate::screens::SelectedProject(selected));
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path(&path)) as Rc<dyn dioxus::history::History>,
            Router::<crate::routes::Route> {}
        }
    }
}

fn node_text(node: &TemplateNode, owner: &VNode, dom: &VirtualDom) -> String {
    match node {
        TemplateNode::Text { text } => text.to_string(),
        TemplateNode::Element { children, .. } => children.iter().map(|child| node_text(child, owner, dom)).collect(),
        TemplateNode::Dynamic { id } => match &owner.dynamic_nodes[*id] {
            DynamicNode::Text(text) => text.value.clone(),
            DynamicNode::Fragment(nodes) => nodes.iter().flat_map(|node| node.template.roots.iter().map(|root| node_text(root, node, dom))).collect(),
            DynamicNode::Component(component) => component.mounted_scope(*id, owner, dom).and_then(|scope| scope.try_root_node()).map(|node| node.template.roots.iter().map(|root| node_text(root, node, dom)).collect()).unwrap_or_default(),
            DynamicNode::Placeholder(_) => String::new(),
        },
    }
}

fn find_listener(node: &TemplateNode, owner: &VNode, dom: &VirtualDom, tag_name: &str, label: &str, event: &str) -> Option<ElementId> {
    match node {
        TemplateNode::Element { tag, attrs, children, .. } => {
            if *tag == tag_name && node_text(node, owner, dom).contains(label) {
                for attr in *attrs {
                    if let TemplateAttribute::Dynamic { id } = attr {
                        if owner.dynamic_attrs[*id].iter().any(|attribute| attribute.name == event && matches!(&attribute.value, AttributeValue::Listener(_))) {
                            return owner.mounted_dynamic_attribute(*id, dom);
                        }
                    }
                }
            }
            children.iter().find_map(|child| find_listener(child, owner, dom, tag_name, label, event))
        }
        TemplateNode::Dynamic { id } => match &owner.dynamic_nodes[*id] {
            DynamicNode::Component(component) => component.mounted_scope(*id, owner, dom).and_then(|scope| scope.try_root_node()).and_then(|child| child.template.roots.iter().find_map(|root| find_listener(root, child, dom, tag_name, label, event))),
            DynamicNode::Fragment(nodes) => nodes.iter().find_map(|child| child.template.roots.iter().find_map(|root| find_listener(root, child, dom, tag_name, label, event))),
            _ => None,
        },
        _ => None,
    }
}

fn target(dom: &VirtualDom, tag: &str, label: &str, event: &str) -> ElementId {
    let root = dom.base_scope().root_node();
    root.template.roots.iter().find_map(|node| find_listener(node, root, dom, tag, label, event)).unwrap_or_else(|| panic!("missing {event} on {tag}: {label}"))
}

#[derive(Clone, Copy)]
struct Mouse;
impl InteractionLocation for Mouse {
    fn client_coordinates(&self) -> ClientPoint { ClientPoint::new(0.0, 0.0) }
    fn screen_coordinates(&self) -> ScreenPoint { ScreenPoint::new(0.0, 0.0) }
    fn page_coordinates(&self) -> PagePoint { PagePoint::new(0.0, 0.0) }
}
impl InteractionElementOffset for Mouse { fn element_coordinates(&self) -> ElementPoint { ElementPoint::new(0.0, 0.0) } }
impl ModifiersInteraction for Mouse { fn modifiers(&self) -> Modifiers { Modifiers::empty() } }
impl PointerInteraction for Mouse {
    fn trigger_button(&self) -> Option<MouseButton> { Some(MouseButton::Primary) }
    fn held_buttons(&self) -> MouseButtonSet { MouseButtonSet::default() }
}
impl HasMouseData for Mouse { fn as_any(&self) -> &dyn std::any::Any { self } }

#[derive(Clone)]
struct TextInput(String);

impl html::HasFormData for TextInput {
    fn value(&self) -> String { self.0.clone() }
    fn valid(&self) -> bool { true }
    fn values(&self) -> Vec<(String, html::FormValue)> { Vec::new() }
    fn as_any(&self) -> &dyn std::any::Any { self }
}

impl html::HasFileData for TextInput {
    fn files(&self) -> Vec<html::FileData> { Vec::new() }
}

struct NativeEventConverter;

macro_rules! convert_event {
    (convert_mouse_data, MouseData, $event:ident) => {
        html::MouseData::new(*$event.downcast::<Mouse>().expect("mouse payload"))
    };
    (convert_form_data, FormData, $event:ident) => {
        html::FormData::new($event.downcast::<TextInput>().expect("form payload").clone())
    };
    ($method:ident, $data:ident, $event:ident) => {
        panic!("unsupported test event conversion: {}", stringify!($method))
    };
}

macro_rules! impl_native_event_converter {
    (enum Event {
        $(
            #[convert = $method:ident]
            #[events = [$($events:tt)*]]
            $(#[raw = [$($raw:tt)*]])?
            $group:ident($data:ident),
        )*
    }) => {
        impl html::HtmlEventConverter for NativeEventConverter {
            $(fn $method(&self, _event: &PlatformEventData) -> html::$data {
                convert_event!($method, $data, _event)
            })*
        }
    };
}

html::with_html_event_groups!(impl_native_event_converter);

fn dispatch(dom: &VirtualDom, name: &str, element: ElementId, data: impl std::any::Any) {
    static CONVERTER: std::sync::Once = std::sync::Once::new();
    CONVERTER.call_once(|| html::set_event_converter(Box::new(NativeEventConverter)));
    let data = Rc::new(PlatformEventData::new(Box::new(data)));
    dom.runtime().handle_event(name, Event::new(data, true).into_any(), element);
}

pub(crate) fn click(dom: &VirtualDom, label: &str) {
    dispatch(dom, "click", target(dom, "button", label, "onclick"), Mouse);
}

pub(crate) fn input(dom: &VirtualDom, tag: &str, value: &str) {
    dispatch(dom, "input", target(dom, tag, "", "oninput"), TextInput(value.to_owned()));
}

pub(crate) fn change(dom: &VirtualDom, tag: &str, value: &str) {
    dispatch(dom, "change", target(dom, tag, "", "onchange"), TextInput(value.to_owned()));
}

pub(crate) fn settle(dom: &mut VirtualDom) { for _ in 0..20 { dom.process_events(); dom.render_immediate_to_vec(); } }

fn mounted(path: &str, failure: Option<&str>) -> (VirtualDom, Arc<FixtureTransport>) {
    let transport = Arc::new(FixtureTransport { failure: failure.map(str::to_owned), ..Default::default() });
    crate::api::set_test_transport(Some(transport.clone()));
    let mut dom = VirtualDom::new_with_props(fixture, path.to_owned());
    dom.rebuild_in_place();
    settle(&mut dom);
    (dom, transport)
}

fn render(path: &str, failure: Option<&str>) -> (String, Arc<FixtureTransport>) {
    let transport = Arc::new(FixtureTransport { failure: failure.map(str::to_owned), ..Default::default() });
    crate::api::set_test_transport(Some(transport.clone()));
    let mut dom = VirtualDom::new_with_props(fixture, path.to_owned());
    dom.rebuild_in_place();
    settle(&mut dom);
    let html = dioxus_ssr::render(&dom);
    drop(dom);
    crate::api::set_test_transport(None);
    (html, transport)
}

#[test]
fn routed_agent_directory_fetches_project_and_displays_session_link() {
    let (html, transport) = render("/agents?project=alpha", None);
    assert!(html.contains("Writer") && html.contains("Writes reports") && html.contains("/agents/writer/session?project=alpha"), "{html}");
    assert!(transport.requests.lock().unwrap().iter().any(|r| r.url == "/api/agents?partial=true" && r.project_id.as_deref() == Some("alpha")));
    let (html, _) = render("/agents?project=alpha", Some("/api/agents?"));
    assert!(html.contains("fixture failure") && html.contains("Try again"), "{html}");
}

#[test]
fn routed_agent_profile_selects_overview_and_settings() {
    let (overview, calls) = render("/agents/writer/overview?project=alpha", None);
    assert!(overview.contains("Start a session") && overview.contains("Example model"), "{overview}");
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url == "/api/agents/writer" && r.project_id.as_deref() == Some("alpha")));
    let (settings, _) = render("/agents/writer/settings?project=alpha", None);
    assert!(settings.contains("Agent settings") && settings.contains("Read-only") && settings.contains("Back to overview"), "{settings}");
    let (error, _) = render("/agents/writer/settings?project=alpha", Some("/api/agents/writer"));
    assert!(error.contains("fixture failure") && error.contains("Try again"), "{error}");
}

#[test]
fn routed_threads_hide_other_agents_and_request_scoped_page() {
    let (mut dom, calls) = mounted("/agents/writer/threads?project=alpha", None);
    let html = dioxus_ssr::render(&dom);
    assert!(html.contains("No conversations on this page.") && !html.contains("Foreign thread") && html.contains("Next"), "{html}");
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url.contains("/api/memory/threads?") && r.url.contains("page=0") && r.project_id.as_deref() == Some("alpha")));
    click(&dom, "Next");
    settle(&mut dom);
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url.contains("/api/memory/threads?") && r.url.contains("page=1")));
    drop(dom);
    let (error, _) = render("/agents/writer/threads?project=alpha", Some("/api/memory/threads?"));
    assert!(error.contains("fixture failure"), "{error}");
}

#[test]
fn routed_agent_traces_construct_agent_filter() {
    let (html, calls) = render("/agents/writer/traces?project=alpha", None);
    assert!(html.contains("Agent traces") && html.contains("Open trace explorer"), "{html}");
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url.contains("entityType=agent") && r.url.contains("entityId=writer") && r.project_id.as_deref() == Some("alpha")));
    let (error, _) = render("/agents/writer/traces?project=alpha", Some("/api/observability/traces?"));
    assert!(error.contains("fixture failure"), "{error}");
}

#[test]
fn routed_shared_directory_and_memory_load_project_data() {
    let (directory, _) = render("/shared?project=alpha", None);
    assert!(directory.contains("/shared/instruction-blocks?project=alpha") && directory.contains("/shared/memory?project=alpha"), "{directory}");
    let (mut dom, calls) = mounted("/shared/memory?project=alpha", None);
    let memory = dioxus_ssr::render(&dom);
    assert!(memory.contains("writer") && memory.contains("Next page") && memory.contains("Shared resources"), "{memory}");
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url == "/api/memory/configurations" && r.project_id.as_deref() == Some("alpha")));
    click(&dom, "Next page");
    settle(&mut dom);
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url == "/api/memory/configurations?after=next"));
    click(&dom, "First page");
    settle(&mut dom);
    assert!(calls.requests.lock().unwrap().iter().filter(|r| r.url == "/api/memory/configurations").count() >= 2);
    drop(dom);
    let (error, _) = render("/shared/memory?project=alpha", Some("/api/memory/configurations"));
    assert!(error.contains("fixture failure") && error.contains("Try again"), "{error}");
}

#[test]
fn routed_logs_show_page_and_scoped_requests() {
    let (mut dom, calls) = mounted("/logs?project=alpha", None);
    let html = dioxus_ssr::render(&dom);
    assert!(html.contains("entry") && html.contains("Next page") && html.contains("/spans?project=alpha"), "{html}");
    #[cfg(not(target_arch = "wasm32"))]
    assert!(html.contains("Release review") && html.contains(">2027-01-01T10:00:00Z</time>"), "{html}");
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url.contains("/api/logs?") && r.url.contains("page=1") && r.project_id.as_deref() == Some("alpha")));
    click(&dom, "Next page");
    settle(&mut dom);
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url.contains("/api/logs?") && r.url.contains("page=2")));
    click(&dom, "Previous page");
    settle(&mut dom);
    assert!(calls.requests.lock().unwrap().iter().filter(|r| r.url.contains("/api/logs?") && r.url.contains("page=1")).count() >= 2);
    drop(dom);
    let (error, _) = render("/logs?project=alpha", Some("/api/logs/transports"));
    assert!(error.contains("fixture failure"), "{error}");
}

#[test]
fn routed_workflow_traces_keep_run_in_link_and_request() {
    let (run, _) = render("/workflows/review/graph/run-1?project=alpha", None);
    assert!(run.contains("Run run-1") && run.contains("Status: success"), "{run}");
    let run = run.replace("&#38;", "&").replace("&amp;", "&");
    assert!(run.contains("href=\"/workflows/review/traces?project=alpha&run_id=run-1\""), "{run}");
    let (traces, calls) = render("/workflows/review/traces?project=alpha&run_id=run-1", None);
    assert!(traces.contains("Current run: run-1") && traces.contains("No traces found."), "{traces}");
    assert!(calls.requests.lock().unwrap().iter().any(|r| r.url.contains("/api/observability/traces?") && r.url.contains("runId=run-1") && r.project_id.as_deref() == Some("alpha")));
    let (error, _) = render("/workflows/review/traces?project=alpha&run_id=run-1", Some("/api/observability/traces?"));
    assert!(error.contains("fixture failure"), "{error}");
}
