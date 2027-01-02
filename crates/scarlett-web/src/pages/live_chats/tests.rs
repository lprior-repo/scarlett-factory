use std::rc::Rc;

use dioxus::prelude::*;
use serde_json::json;

use super::{Agent, Conversation, Loaded, Message, NewChat, Thread};
use crate::routes::Route;

#[derive(Clone, Debug, PartialEq, Routable)]
enum FixtureRoute {
    #[route("/")]
    FixturePage {},
}

#[component]
fn FixturePage() -> Element {
    let detail = use_context::<bool>();
    let agent = Agent {
        id: "research".into(),
        name: "Research assistant".into(),
        description: "Investigates releases".into(),
        memory: None,
    };
    if detail {
        let loaded = Loaded {
            resource_id: "project-a".into(),
            thread: Thread {
                id: "thread-one".into(),
                resource_id: "project-a".into(),
                title: Some("Release review".into()),
                metadata: Some(json!({"scarlettChat": {"agentId": "research"}})),
            },
            agent,
            messages: vec![Message {
                id: "message-one".into(),
                role: "user".into(),
                content: json!("Review the release"),
                created_at: None,
            }],
        };
        rsx! { Conversation { project_id: "project-a".to_owned(), loaded, new_route: Route::ChatsNew { project_id: "project-a".into() } } }
    } else {
        rsx! { NewChat { project_id: "project-a".to_owned(), resource_id: "project-a".to_owned(), agents: vec![agent], entry: None, on_retry: |_| {} } }
    }
}

fn fixture(detail: bool) -> Element {
    use_context_provider(|| detail);
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/")) as Rc<dyn dioxus::history::History>,
            Router::<FixtureRoute> {}
        }
    }
}

fn render(detail: bool) -> String {
    let mut dom = VirtualDom::new_with_props(fixture, detail);
    dom.rebuild_in_place();
    dioxus_ssr::render(&dom)
}

#[test]
fn populated_chat_shows_transcript_and_controls() {
    let html = render(true);
    for expected in ["Release review", "Research assistant", "Review the release", "New conversation", "Reload", "Message", "Send"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
}

#[test]
fn new_chat_shows_available_agent_and_creation_controls() {
    let html = render(false);
    for expected in ["New chat", "Research assistant", "Investigates releases", "Title (optional)", "Create chat"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
}
