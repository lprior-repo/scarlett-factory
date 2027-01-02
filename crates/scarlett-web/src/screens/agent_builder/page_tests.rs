use std::{rc::Rc, sync::{Arc, Mutex}};

use dioxus::prelude::*;
use serde_json::{Value, json};

use super::{BuilderClient, RequestSpec, ScreenContext, StreamEvent, Transport};
use super::api::TransportFuture;

#[derive(Default)]
struct CatalogTransport(Mutex<Vec<RequestSpec>>);

impl Transport for CatalogTransport {
    fn execute(&self, request: RequestSpec) -> TransportFuture<Value> {
        let response = if request.url.contains("/agents") {
            json!({"agents":[{"id":"research", "name":"Research assistant", "description":"Studies release notes"}]})
        } else if request.url.contains("/skills") {
            json!({"skills":[{"id":"summarize", "name":"Release summary", "description":"Summarizes release notes"}]})
        } else {
            json!({"registries":[]})
        };
        self.0.lock().unwrap().push(request);
        Box::pin(async move { Ok(response) })
    }

    fn stream(&self, _: RequestSpec) -> TransportFuture<Vec<StreamEvent>> {
        Box::pin(async { Ok(Vec::new()) })
    }
}

#[derive(Clone)]
struct CatalogClient(BuilderClient);

#[derive(Clone, Debug, PartialEq, Routable)]
enum CatalogRoute {
    #[route("/agent-builder/agents")]
    AgentCatalog {},
    #[route("/agent-builder/skills")]
    SkillCatalog {},
}

#[component]
fn AgentCatalog() -> Element {
    super::agents_list(use_context::<CatalogClient>().0, ScreenContext::default())
}

#[component]
fn SkillCatalog() -> Element {
    super::skills_list(use_context::<CatalogClient>().0, ScreenContext::default())
}

fn page((path, transport): (String, Arc<CatalogTransport>)) -> Element {
    use_context_provider(|| CatalogClient(BuilderClient::new(transport, "workshop")));
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path(&path)) as Rc<dyn dioxus::history::History>,
            Router::<CatalogRoute> {}
        }
    }
}

fn rendered(path: &str) -> (String, Arc<CatalogTransport>) {
    let transport = Arc::new(CatalogTransport::default());
    let mut dom = VirtualDom::new_with_props(page, (path.to_owned(), transport.clone()));
    dom.rebuild_in_place();
    for _ in 0..12 {
        dom.process_events();
        dom.render_immediate_to_vec();
    }
    (dioxus_ssr::render(&dom), transport)
}

#[test]
fn agents_navigation_displays_loaded_agent_and_detail_link() {
    let (html, transport) = rendered("/agent-builder/agents");
    for expected in ["Research assistant", "Studies release notes", "Search agents", "/agent-builder/agents/research/view"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(transport.0.lock().unwrap().iter().any(|request| request.url.contains("/agents") && request.project_id.as_deref() == Some("workshop")));
}

#[test]
fn skills_navigation_displays_loaded_skill_and_editor_link() {
    let (html, transport) = rendered("/agent-builder/skills");
    for expected in ["Release summary", "Summarizes release notes", "Search skills", "/agent-builder/skills/summarize/edit"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(transport.0.lock().unwrap().iter().any(|request| request.url.contains("/skills") && request.project_id.as_deref() == Some("workshop")));
}
