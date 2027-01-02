use std::{cell::RefCell, rc::Rc};

use dioxus::prelude::*;
use serde_json::{Value, json};

thread_local! {
    static REQUESTS: RefCell<Option<Vec<(String, Option<String>)>>> = const { RefCell::new(None) };
}

pub(super) fn response(url: &str, project_id: Option<&str>) -> Option<Value> {
    REQUESTS.with(|requests| {
        let mut requests = requests.borrow_mut();
        let requests = requests.as_mut()?;
        requests.push((url.to_owned(), project_id.map(str::to_owned)));
        match url {
            "/api/scores/scorers" => Some(json!({
                "quality": {
                    "scorer": {"config": {"id": "quality", "name": "Quality review", "description": "Checks answers"}},
                    "source": "fs",
                    "agentIds": ["assistant"]
                }
            })),
            "/api/system/packages" => Some(json!({"cmsEnabled": true})),
            _ => None,
        }
    })
}

#[derive(Clone, Debug, PartialEq, Routable)]
enum Route {
    #[route("/factories/:project_id/scorers")]
    Scorers { project_id: String },
}

#[component]
fn Scorers(project_id: String) -> Element {
    rsx! { super::list::ScorersListPage { project_id } }
}

fn page() -> Element {
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/factories/workshop/scorers")) as Rc<dyn dioxus::history::History>,
            Router::<Route> {}
        }
    }
}

#[test]
fn scorer_navigation_displays_loaded_data_and_controls() {
    REQUESTS.with(|requests| *requests.borrow_mut() = Some(Vec::new()));
    let mut dom = VirtualDom::new(page);
    dom.rebuild_in_place();
    for _ in 0..12 {
        dom.process_events();
        dom.render_immediate_to_vec();
    }
    let html = dioxus_ssr::render(&dom);
    for expected in ["Quality review", "Checks answers", "Search scorers", "Filesystem", "New scorer", "/factories/workshop/scorers/quality"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    REQUESTS.with(|requests| {
        let requests = requests.borrow_mut().take().unwrap();
        assert!(requests.iter().any(|(url, project)| url == "/api/scores/scorers" && project.as_deref() == Some("workshop")));
    });
}
