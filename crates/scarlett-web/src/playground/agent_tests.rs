use std::rc::Rc;

use dioxus::prelude::*;

use super::*;

#[derive(Clone, Debug, PartialEq, Routable)]
enum DirectoryRoute {
    #[route("/agents")]
    Directory {},
}

#[component]
fn Directory() -> Element {
    let agents = vec![client::Agent {
        id: "research".into(),
        name: "Research assistant".into(),
        description: "Studies release notes".into(),
        memory: None,
    }];
    rsx! { AgentDirectoryEntries { agents, project_id: "workshop".to_owned() } }
}

fn directory_fixture() -> Element {
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/agents")) as Rc<dyn dioxus::history::History>,
            Router::<DirectoryRoute> {}
        }
    }
}

#[component]
fn Views() -> Element {
    let profile = Profile {
        agent: client::Agent { id: "research".into(), name: "Research assistant".into(), description: "Studies release notes".into(), memory: Some(serde_json::json!({"readOnly": true})) },
        model: Some(serde_json::json!({"name": "Example model"})),
    };
    let threads = vec![
        client::Thread { id: "own".into(), resource_id: "person".into(), title: Some("Release notes".into()), metadata: Some(client::agent_metadata("research")) },
        client::Thread { id: "other".into(), resource_id: "person".into(), title: Some("Other agent conversation".into()), metadata: Some(client::agent_metadata("other")) },
    ];
    let filters = ObservabilityFilters { entity_type: Some("agent".into()), entity_id: Some("research".into()), ..Default::default() };
    rsx! {
        ProfileDetails { profile: profile.clone(), project_id: "workshop".to_owned(), tab: AgentTab::Overview }
        ProfileDetails { profile, project_id: "workshop".to_owned(), tab: AgentTab::Settings }
        ThreadLinks { threads, agent_id: "research".to_owned(), project_id: "workshop".to_owned() }
        ThreadLinks { threads: Vec::new(), agent_id: "research".to_owned(), project_id: "workshop".to_owned() }
        AgentTraceHeading { project_id: "workshop".to_owned(), filters }
    }
}

#[derive(Clone, Debug, PartialEq, Routable)]
enum ViewsRoute {
    #[route("/views")]
    Views {},
}

fn views_fixture() -> Element {
    rsx! {
        dioxus::router::components::HistoryProvider {
            history: move |_| Rc::new(dioxus::history::MemoryHistory::with_initial_path("/views")) as Rc<dyn dioxus::history::History>,
            Router::<ViewsRoute> {}
        }
    }
}

#[test]
fn agent_views_show_profile_scoped_conversations_and_trace_navigation() {
    let mut dom = VirtualDom::new(views_fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    for expected in ["Example model", "Read-only", "/agents/research/settings?project=workshop", "/agents/research/overview?project=workshop", "/agents/research/threads/own?project=workshop", "Release notes", "No conversations on this page.", "Open trace explorer", "entityType=agent", "entityId=research"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(!html.contains("Other agent conversation"));
}

#[test]
fn directory_shows_agent_details_and_scoped_link() {
    let mut dom = VirtualDom::new(directory_fixture);
    dom.rebuild_in_place();
    let html = dioxus_ssr::render(&dom);
    for expected in [
        "Research assistant",
        "Studies release notes",
        "/agents/research?project=workshop",
        "/agents/research/session?project=workshop",
    ] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
}
