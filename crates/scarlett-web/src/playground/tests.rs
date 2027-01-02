use super::*;

#[test]
fn workflow_and_span_routes_preserve_project_and_run() {
    for path in ["/spans?project=alpha", "/workflows/review/graph?project=alpha", "/workflows/review/graph/run-1?project=alpha", "/workflows/review/traces?project=alpha", "/workspaces/team/skills/review?project=alpha&path=skills%2Freview"] {
        let route: Route = path.parse().unwrap();
        assert_eq!(route.to_string().parse::<Route>().unwrap(), route);
        assert!(route.to_string().contains("project=alpha"));
    }
}

#[test]
fn agent_session_chat_and_channel_urls_preserve_project_and_thread() {
    for (path, expected) in [
        ("/agents/writer/session?project=alpha", Route::AgentPage { agent_id: "writer".into(), tab: AgentTab::Session, project: Some("alpha".into()) }),
        ("/agents/writer/session/thread-1?project=alpha", Route::AgentConversation { agent_id: "writer".into(), tab: ConversationTab::Session, thread_id: "thread-1".into(), project: Some("alpha".into()) }),
        ("/agents/writer/channels?project=alpha", Route::AgentPage { agent_id: "writer".into(), tab: AgentTab::Channels, project: Some("alpha".into()) }),
        ("/agents/writer/chat?project=alpha", Route::AgentPage { agent_id: "writer".into(), tab: AgentTab::Chat, project: Some("alpha".into()) }),
        ("/agents/writer/chat/thread-2?project=alpha", Route::AgentConversation { agent_id: "writer".into(), tab: ConversationTab::Chat, thread_id: "thread-2".into(), project: Some("alpha".into()) }),
    ] {
        let parsed: Route = path.parse().unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(parsed.to_string().parse::<Route>().unwrap(), expected);
    }
}
