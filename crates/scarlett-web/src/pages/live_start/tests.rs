use std::rc::Rc;

use dioxus::prelude::*;
use serde_json::json;

use super::{StartForm, WorkflowDetail, WorkflowList, WorkflowListItem};

#[derive(Clone, Debug, PartialEq, Routable)]
enum FixtureRoute {
    #[route("/")]
    FixturePage {},
}

#[component]
fn FixturePage() -> Element {
    let workflow = WorkflowDetail {
        name: "Release review".into(),
        slug: "release".into(),
        description: "Review a release".into(),
        filename: "release.yaml".into(),
        workflow_version_id: "version-one".into(),
        settings: json!({}),
        graph: String::new(),
    };
    let items = vec![WorkflowListItem {
        name: workflow.name.clone(),
        slug: workflow.slug.clone(),
        filename: workflow.filename.clone(),
        workflow_version_id: workflow.workflow_version_id.clone(),
    }];
    rsx! {
        WorkflowList { project_id: "factory-a".to_owned(), workflows: items, selected: Some("release".to_owned()) }
        StartForm { project_id: "factory-a".to_owned(), workflow }
    }
}

#[component]
fn Fixture() -> Element {
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/")) as Rc<dyn dioxus::history::History>,
            Router::<FixtureRoute> {}
        }
    }
}

#[test]
fn selected_workflow_shows_configuration_and_controls() {
    let mut dom = VirtualDom::new(Fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    for expected in ["Release review", "release.yaml", "Review a release", "aria-current=\"page\"", "Run title", "Goal", "JSON inputs", "Start run"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
}
