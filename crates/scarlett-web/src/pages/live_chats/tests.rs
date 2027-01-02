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

#[test]
fn conversation_reload_restores_approval_and_saves_the_resumed_reply() -> Result<(), String> {
    use std::sync::{Arc, Mutex};
    use crate::playground::routed_tests::{click, settle};
    use crate::screens::agent_builder::{ClientError, RequestSpec, StreamEvent, Transport};
    struct Server(Mutex<Vec<String>>);
    impl Transport for Server {
        fn execute(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn Future<Output = Result<serde_json::Value, ClientError>>>> {
            assert_eq!(request.project_id.as_deref(), Some("project-a"));
            assert!(matches!(request.method, "GET" | "POST"), "unexpected request: {request:?}");
            let result = (|| match request.method {
                "GET" => {
                    assert_eq!(request.url, "/api/agents/research/suspended-runs?threadId=thread-one&resourceId=project-a");
                    Ok(json!({"runs":[{"runId":"run-one","threadId":"thread-one","toolCalls":[{"toolCallId":"call-one","toolName":"inspect_release","args":{"tag":"release-1"},"requiresApproval":true,"approvalBinding":{"nonce":"round-one"}}]}]}))
                }
                "POST" => {
                    assert_eq!(request.url, "/api/memory/save-messages?agentId=research");
                    let mut message = request.body.ok_or_else(|| ClientError::new(None, "missing save-messages body"))?["messages"][0].clone();
                    assert_eq!(message["threadId"], "thread-one");
                    assert_eq!(message["role"], "assistant");
                    assert!(message["content"].to_string().contains("Release reviewed"));
                    let role = message["role"].as_str().ok_or_else(|| ClientError::new(None, "missing saved message role"))?;
                    self.0.lock().map_err(|error| ClientError::new(None, error.to_string()))?.push(role.into());
                    message["id"] = json!("saved-reply");
                    Ok(json!({"messages":[message]}))
                }
                _ => Err(ClientError::new(None, format!("unexpected request: {request:?}"))),
            })();
            Box::pin(async move { result })
        }
        fn stream(&self, request: RequestSpec) -> std::pin::Pin<Box<dyn Future<Output = Result<Vec<StreamEvent>, ClientError>>>> {
            assert_eq!(request.url, "/api/agents/research/approve-tool-call");
            assert_eq!(request.body.as_ref().map(|body| &body["approvalBinding"]), Some(&json!({"nonce":"round-one"})));
            Box::pin(async { Ok(vec![
                StreamEvent::Data(json!({"type":"text-delta","runId":"run-one","payload":{"text":"Release reviewed"}})),
                StreamEvent::Data(json!({"type":"finish","runId":"run-one","payload":{"finishReason":"stop"}})),
            ]) })
        }
    }
    let server = Arc::new(Server(Mutex::new(Vec::new())));
    crate::api::set_test_transport(Some(server.clone()));
    let mut page = VirtualDom::new_with_props(fixture, true);
    page.rebuild_in_place();
    settle(&mut page);
    assert!(dioxus_ssr::render(&page).contains("release-1"));
    click(&page, "Approve once");
    settle(&mut page);
    let html = dioxus_ssr::render(&page);
    assert!(html.contains("Release reviewed") && !html.contains("Approve once"));
    crate::api::set_test_transport(None);
    assert_eq!(*server.0.lock().map_err(|error| error.to_string())?, ["assistant"]);
    Ok(())
}

