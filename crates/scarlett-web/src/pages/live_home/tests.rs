use std::rc::Rc;

use dioxus::prelude::*;

use super::{RecentRun, RunsApi};
use crate::screens::runs::model::Run;

#[derive(Clone, Debug, PartialEq, Routable)]
enum FixtureRoute {
    #[route("/")]
    FixturePage {},
}

#[component]
fn FixturePage() -> Element {
    let run: Run = serde_json::from_value(serde_json::json!({
        "id": "run-one",
        "title": "Release check",
        "workflow": { "name": "Release review" },
        "lifecycle": { "status": { "kind": "running" } }
    })).expect("run fixture");
    rsx! {
        RecentRun {
            project_id: "factory-a".to_owned(),
            api: RunsApi::http(),
            run,
            on_refresh: |_| {},
            on_notice: |_| {},
        }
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
fn recent_running_run_shows_details_and_cancel_action() {
    let mut dom = VirtualDom::new(Fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    for expected in ["Release check", "Release review", "running", "Actions for Release check", "Cancel"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(!html.contains(">Retry<"), "running run cannot be retried: {html}");
}
