use std::{rc::Rc, sync::{Arc, Mutex}};

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{Capabilities, Navigation, ScreenContext, StudioClient};
use super::api::{RequestSpec, Transport, TransportFuture};

#[derive(Default)]
struct PageTransport(Mutex<Vec<RequestSpec>>);

impl Transport for PageTransport {
    fn execute(&self, request: RequestSpec) -> TransportFuture {
        let response = if request.url.ends_with("/processors") {
            json!({"processors": [{"id":"sanitize", "name":"Sanitize message", "description":"Remove credentials", "phases":["inputStep"]}]})
        } else if request.url.ends_with("/processors/sanitize") {
            json!({"id":"sanitize", "name":"Sanitize message", "description":"Remove credentials", "phases":["inputStep"]})
        } else if request.url.ends_with("/servers/catalog") {
            json!({"id":"catalog", "name":"Catalog connection", "version":"2.4", "description":"Internal catalog", "transports":["sse"], "tasks_capability":false,"events_capability":false})
        } else if request.url.ends_with("/servers") {
            json!({"servers":[{"id":"catalog", "name":"Catalog connection", "tools":[{"toolType":"agent"}]}]})
        } else {
            json!({"tools":[]})
        };
        self.0.lock().unwrap().push(request);
        Box::pin(async move { Ok(response) })
    }
}

#[derive(Clone)]
struct PageContext(ScreenContext);

#[derive(Clone, Debug, PartialEq, Routable)]
enum PageRoute {
    #[route("/factories/:project_id/processors")]
    ProcessorList { project_id: String },
    #[route("/factories/:project_id/processors/:processor_id")]
    ProcessorDetail { project_id: String, processor_id: String },
    #[route("/factories/:project_id/mcps")]
    ServerList { project_id: String },
    #[route("/factories/:project_id/mcps/:server_id")]
    ServerDetail { project_id: String, server_id: String },
}

#[component]
fn ProcessorList(project_id: String) -> Element {
    let context = use_context::<PageContext>().0;
    rsx! { super::ProcessorsScreen { context } }
}

#[component]
fn ProcessorDetail(project_id: String, processor_id: String) -> Element {
    let context = use_context::<PageContext>().0;
    rsx! { super::ProcessorScreen { context, processor_id } }
}

#[component]
fn ServerList(project_id: String) -> Element {
    let context = use_context::<PageContext>().0;
    rsx! { super::McpsScreen { context } }
}

#[component]
fn ServerDetail(project_id: String, server_id: String) -> Element {
    let context = use_context::<PageContext>().0;
    rsx! { super::McpServerScreen { context, server_id, tool: None, task: None, event: None, status: None, surface: None, client: None } }
}

fn page((path, transport): (String, Arc<PageTransport>)) -> Element {
    use_context_provider(|| PageContext(ScreenContext {
        client: StudioClient::new(transport).with_project_id("workshop"),
        navigation: Navigation::new(|_, _| {}),
        origin: "https://scarlett.test".into(),
        capabilities: Capabilities { can_execute_tools: true, can_edit_mcp: true, tool_provider_admin: true },
    }));
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path(&path)) as Rc<dyn dioxus::history::History>,
            Router::<PageRoute> {}
        }
    }
}

fn rendered(path: &str) -> (String, Arc<PageTransport>) {
    let transport = Arc::new(PageTransport::default());
    let mut dom = VirtualDom::new_with_props(page, (path.to_owned(), transport.clone()));
    dom.rebuild_in_place();
    for _ in 0..12 {
        dom.process_events();
        dom.render_immediate_to_vec();
    }
    (dioxus_ssr::render(&dom), transport)
}

fn requested(transport: &PageTransport, suffix: &str) {
    let requests = transport.0.lock().unwrap();
    assert!(requests.iter().any(|request| request.url.ends_with(suffix)));
    assert!(requests.iter().all(|request| request.project_id.as_deref() == Some("workshop")));
}

#[test]
fn processor_list_shows_loaded_processor_and_project_detail_link() {
    let (html, transport) = rendered("/factories/workshop/processors");
    for expected in ["Sanitize message", "Remove credentials", "Search processors", "/factories/workshop/processors/sanitize"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    requested(&transport, "/processors");
}

#[test]
fn processor_detail_shows_loaded_identity_and_execution_controls() {
    let (html, transport) = rendered("/factories/workshop/processors/sanitize");
    for expected in ["Sanitize message", "Remove credentials", "processor-phase", "Test Message", "processor-context", "Run processor"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    requested(&transport, "/processors/sanitize");
}

#[test]
fn server_list_shows_loaded_server_and_project_detail_link() {
    let (html, transport) = rendered("/factories/workshop/mcps");
    for expected in ["MCP Servers", "Catalog connection", "Search MCP servers", "/factories/workshop/mcps/catalog"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    requested(&transport, "/servers");
}

#[test]
fn server_detail_shows_loaded_identity_connection_and_capability_state() {
    let (html, transport) = rendered("/factories/workshop/mcps/catalog");
    for expected in ["Catalog connection", "Available tools", "Events", "does not advertise event capability", "This MCP server supports SSE.", "https://scarlett.test/api/mcp/catalog/sse"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(!html.contains("https://scarlett.test/api/mcp/catalog/mcp"), "SSE-only server advertised an HTTP endpoint: {html}");
    requested(&transport, "/servers/catalog");
}
