use std::{any::Any, cell::RefCell, rc::Rc, str::FromStr};

use dioxus::{
    core::{AttributeValue, DynamicNode, Event, ListenerCallback, TemplateNode, VirtualDom},
    html::{FileData, FormData, FormValue, HasFileData, HasFormData},
    prelude::*,
};
use futures::FutureExt;
use serde_json::{Value, json};

use super::{
    PromptPickerView,
    client::{
        self, Call, Failure, Outcome, SaveRequest, Transport, Verb, create, load, load_version,
        publish, read_choices, restore, save,
    },
    memory::{Limit, ModelRef},
    model::{BlockBody, Draft, EntityConfig, McpClient, ScorerConfig, SkillConfig, Strategy},
    routes::Place,
    rules::RuleGroup,
    schema::Variable,
    section::Section,
    session::{ProjectChange, Session, Viewing},
    skills::skill_files,
};
use crate::routes::Route;

type Reply = Result<Value, Failure>;

struct Server<F> {
    reply: F,
    calls: RefCell<Vec<Call>>,
}

impl<F: Fn(Verb, &str) -> Reply> Server<F> {
    fn new(reply: F) -> Self {
        Self {
            reply,
            calls: RefCell::new(Vec::new()),
        }
    }

    fn writes(&self) -> Vec<(Verb, String, Option<Value>)> {
        self.calls
            .borrow()
            .iter()
            .filter(|call| call.verb != Verb::Get)
            .map(|call| (call.verb, call.url.clone(), call.body.clone()))
            .collect()
    }
}

impl<F: Fn(Verb, &str) -> Reply> Transport for Server<F> {
    async fn send(&self, call: Call) -> Reply {
        let reply = (self.reply)(call.verb, &call.url);
        self.calls.borrow_mut().push(call);
        reply
    }
}

fn now<T>(future: impl Future<Output = T>) -> T {
    future
        .now_or_never()
        .unwrap_or_else(|| panic!("the mock server always answers at once"))
}

fn missing() -> Reply {
    Err(Failure::http(404, &json!({"error": "not found"})))
}

fn versions(ids: &[(&str, u64)]) -> Value {
    json!({
        "versions": ids.iter().map(|(id, number)| json!({"id": id, "versionNumber": number})).collect::<Vec<_>>(),
        "hasMore": false
    })
}

fn ready() -> Draft {
    let mut draft = Draft::default();
    draft.name = "Support".into();
    draft.model = ModelRef {
        provider: "openai".into(),
        name: "gpt-5".into(),
    };
    draft.blocks[0].body = BlockBody::Text("Be kind.".into());
    draft
}

fn named(key: u64, name: &str) -> Variable {
    let mut variable = Variable::blank(key);
    variable.name = name.into();
    variable
}

fn long() -> String {
    "x".repeat(501)
}

fn wordy() -> EntityConfig {
    EntityConfig {
        description: Some(long()),
        rules: None,
    }
}

fn stored_agent() -> Value {
    json!({
        "id": "support",
        "name": "Support",
        "description": "Answers questions",
        "activeVersionId": "v1",
        "model": {"provider": "openai", "name": "gpt-5"},
        "instructions": [
            {"type": "prompt_block", "content": "Be kind."},
            {"type": "prompt_block_ref", "id": "tone"}
        ],
        "workflows": {"refund": {}},
        "memory": {"options": {"lastMessages": 20, "semanticRecall": false, "readOnly": false}}
    })
}

fn agent_server(latest: &'static str) -> Server<impl Fn(Verb, &str) -> Reply> {
    Server::new(move |verb, url| match verb {
        Verb::Get if url.contains("/prompt-blocks/") => Ok(json!({"activeVersionId": "p1"})),
        Verb::Get if url.contains("/versions?") => Ok(versions(&[(latest, 2), ("v1", 1)])),
        Verb::Get => Ok(stored_agent()),
        _ => Ok(json!({"id": "made"})),
    })
}

fn opened() -> Session {
    let loaded = now(load(&agent_server("v2"), "support")).expect("the agent loads");
    Session::edit("one", "support", loaded)
}

#[test]
fn loading_without_embedded_versions_reads_the_draft_then_the_endpoint() {
    let server = agent_server("v2");
    now(load(&server, "support")).expect("the agent loads");
    let calls = server.calls.borrow();
    let urls: Vec<_> = calls.iter().map(|call| call.url.as_str()).collect();
    assert_eq!(
        urls,
        [
            "/api/stored/agents/support?status=draft",
            "/api/stored/agents/support/versions?page=0&perPage=50&orderBy%5Bfield%5D=createdAt&orderBy%5Bdirection%5D=DESC",
        ]
    );
}

#[test]
fn loading_falls_back_when_embedded_versions_are_empty() {
    let server = Server::new(|verb, url| match verb {
        Verb::Get if url == "/api/stored/agents/support?status=draft" => {
            let mut details = stored_agent();
            details["versions"] = json!([]);
            Ok(details)
        }
        Verb::Get if url.contains("/versions?") => Ok(versions(&[("v2", 2)])),
        _ => missing(),
    });
    let loaded = now(load(&server, "support")).unwrap();
    assert_eq!(loaded.versions.latest_id(), Some("v2"));
    assert_eq!(server.calls.borrow().len(), 2);
}

#[test]
fn loading_falls_back_when_embedded_versions_are_malformed() {
    let server = Server::new(|verb, url| match verb {
        Verb::Get if url == "/api/stored/agents/support?status=draft" => {
            let mut details = stored_agent();
            details["versions"] = json!([{"id": "broken"}]);
            details["hasMore"] = json!(false);
            Ok(details)
        }
        Verb::Get if url.contains("/versions?") => Ok(versions(&[("v2", 2)])),
        _ => missing(),
    });
    let loaded = now(load(&server, "support")).unwrap();
    assert_eq!(loaded.versions.latest_id(), Some("v2"));
    assert_eq!(server.calls.borrow().len(), 2);
}

#[test]
fn loading_falls_back_when_embedded_versions_omit_has_more() {
    let server = Server::new(|verb, url| match verb {
        Verb::Get if url == "/api/stored/agents/support?status=draft" => {
            let mut details = stored_agent();
            details["versions"] = json!([{"id": "v2", "versionNumber": 2}]);
            Ok(details)
        }
        Verb::Get if url.contains("/versions?") => Ok(versions(&[("v2", 2), ("v1", 1)])),
        _ => missing(),
    });
    let loaded = now(load(&server, "support")).unwrap();
    assert_eq!(loaded.versions.latest_id(), Some("v2"));
    assert_eq!(loaded.versions.number("v1"), Some(1));
    assert_eq!(server.calls.borrow().len(), 2);
}

#[test]
fn loading_falls_back_when_embedded_versions_are_truncated() {
    let server = Server::new(|verb, url| match verb {
        Verb::Get if url == "/api/stored/agents/support?status=draft" => {
            let mut details = stored_agent();
            details["versions"] = json!([{
                "id": "v2",
                "versionNumber": 2,
                "createdAt": "2026-12-01T00:00:00Z"
            }]);
            details["hasMore"] = json!(true);
            Ok(details)
        }
        Verb::Get if url.contains("/versions?") => Ok(versions(&[("v2", 2), ("v1", 1)])),
        _ => missing(),
    });
    let loaded = now(load(&server, "support")).unwrap();
    assert_eq!(loaded.versions.latest_id(), Some("v2"));
    assert_eq!(loaded.versions.number("v1"), Some(1));
    assert_eq!(server.calls.borrow().len(), 2);
}

#[test]
fn loading_uses_a_valid_nonempty_embedded_versions_array() {
    let server = Server::new(|verb, url| match verb {
        Verb::Get if url == "/api/stored/agents/support?status=draft" => {
            let mut details = stored_agent();
            details["versions"] = versions(&[("embedded", 3)])["versions"].clone();
            details["hasMore"] = json!(false);
            Ok(details)
        }
        _ => missing(),
    });
    let loaded = now(load(&server, "support")).unwrap();
    assert_eq!(loaded.versions.latest_id(), Some("embedded"));
    assert_eq!(server.calls.borrow().len(), 1);
}

#[test]
fn published_only_agent_loads_a_valid_version_without_a_draft_gate() {
    let server = Server::new(|verb, url| match (verb, url) {
        (Verb::Get, "/api/stored/agents/support/versions/published") => Ok(stored_agent()),
        _ => missing(),
    });
    let draft = now(load_version(&server, "support", "published")).unwrap();
    assert_eq!(draft.name, "Support");
    assert_eq!(server.calls.borrow().len(), 1);
}

#[test]
fn missing_agent_version_load_reports_not_found() {
    let server = Server::new(|_, _| missing());
    let error = now(load_version(&server, "gone", "v1")).unwrap_err();
    assert_eq!(error.status, Some(404));
    assert_eq!(error.message, "not found");
}

#[test]
fn bogus_version_surfaces_its_own_failure_without_reading_a_draft() {
    let server = Server::new(|verb, url| match (verb, url) {
        (Verb::Get, "/api/stored/agents/support?status=draft") => Ok(stored_agent()),
        (Verb::Get, "/api/stored/agents/support/versions/bogus") => missing(),
        _ => missing(),
    });
    let error = now(load_version(&server, "support", "bogus")).unwrap_err();
    assert_eq!(error.status, Some(404));
    assert_eq!(error.message, "not found");
    let calls = server.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].url.ends_with("/versions/bogus"));
}

fn send_save(
    server: &impl Transport,
    session: &Session,
    draft: &mut Draft,
    overwrite: bool,
) -> Result<Outcome<client::Versions>, Failure> {
    now(save(
        server,
        draft,
        SaveRequest {
            agent: "support",
            before: &session.saved,
            base: session.base.as_deref(),
            overwrite,
            message: " Softer tone ",
        },
    ))
}

#[test]
fn creating_an_agent_sends_the_upstream_body() {
    let mut draft = ready();
    draft.description = "Answers questions".into();
    draft.blocks[0].rules = serde_json::from_value::<Option<RuleGroup>>(json!({
        "operator": "AND",
        "conditions": [{"field": "tier", "operator": "equals", "value": "gold"}]
    }))
    .expect("rules");
    draft.add_block(BlockBody::Shared("tone".into()), None);
    draft.tools.insert(
        "search".into(),
        EntityConfig {
            description: Some("Look things up".into()),
            rules: None,
        },
    );
    draft
        .tools
        .insert("from-mcp".into(), EntityConfig::default());
    draft.integration_tools.insert(
        "composio:GITHUB_LIST".into(),
        EntityConfig {
            description: Some("List repositories".into()),
            rules: None,
        },
    );
    draft
        .workflows
        .insert("refund".into(), EntityConfig::default());
    draft
        .agents
        .insert("billing".into(), EntityConfig::default());
    draft.scorers.insert(
        "tone-check".into(),
        ScorerConfig {
            entity: EntityConfig::default(),
            rate: Some(0.1),
        },
    );
    draft.skills.insert(
        "policy".into(),
        SkillConfig {
            strategy: Some(Strategy::Live),
            ..SkillConfig::default()
        },
    );
    draft.memory.enabled = true;
    draft.memory.last_messages = Some(Limit::On(40.0));
    draft.memory.semantic_recall = Some(true);
    draft.memory.read_only = Some(false);
    draft.memory.vector = Some("pg".into());
    draft.memory.embedder = Some("openai/text-embedding-3-small".into());
    draft.variables.push(named(90, "tier"));
    draft.sync_schema();
    draft.mcp_clients.push(McpClient {
        key: 91,
        id: None,
        name: "Docs".into(),
        description: String::new(),
        servers: json!({"default": {"type": "http", "url": "https://mcp.example"}}),
        selected: [("from-mcp".to_owned(), json!({}))].into(),
    });

    let server = agent_server("v2");
    assert_eq!(
        now(create(&server, &mut draft)),
        Ok(Outcome::Done("made".to_owned()))
    );
    assert_eq!(
        server.writes(),
        [
            (
                Verb::Post,
                "/api/stored/mcp-clients".to_owned(),
                Some(json!({
                    "name": "Docs",
                    "servers": {"default": {"type": "http", "url": "https://mcp.example"}}
                })),
            ),
            (
                Verb::Post,
                "/api/stored/agents".to_owned(),
                Some(json!({
                    "name": "Support",
                    "autoPublish": false,
                    "description": "Answers questions",
                    "instructions": [
                        {"type": "prompt_block", "content": "Be kind.", "rules": {
                            "operator": "AND",
                            "conditions": [{"field": "tier", "operator": "equals", "value": "gold"}]
                        }},
                        {"type": "prompt_block_ref", "id": "tone"}
                    ],
                    "model": {"provider": "openai", "name": "gpt-5"},
                    "tools": {"search": {"description": "Look things up"}},
                    "integrationTools": {"composio": {"tools": {"GITHUB_LIST": {"description": "List repositories"}}}},
                    "workflows": {"refund": {}},
                    "agents": {"billing": {}},
                    "mcpClients": {"made": {"tools": {"from-mcp": {}}}},
                    "scorers": {"tone-check": {"sampling": {"type": "ratio", "rate": 0.1}}},
                    "skills": {"policy": {"strategy": "live"}},
                    "memory": {"options": {"lastMessages": 40, "semanticRecall": true, "readOnly": false}},
                    "requestContextSchema": {
                        "type": "object",
                        "properties": {"tier": {"type": "string"}},
                        "required": ["tier"]
                    }
                })),
            ),
        ]
    );
}

#[test]
fn saving_a_draft_sends_the_upstream_body_and_never_publishes() {
    let session = opened();
    let mut draft = session.draft.clone();
    draft.name = "Support desk".into();
    let server = agent_server("v2");
    let saved = send_save(&server, &session, &mut draft, false);
    assert!(matches!(saved, Ok(Outcome::Done(versions)) if versions.latest_id() == Some("v2")));
    assert_eq!(
        server.writes(),
        [(
            Verb::Patch,
            "/api/stored/agents/support".to_owned(),
            Some(json!({
                "name": "Support desk",
                "autoPublish": false,
                "description": "Answers questions",
                "instructions": [
                    {"type": "prompt_block", "content": "Be kind."},
                    {"type": "prompt_block_ref", "id": "tone"}
                ],
                "model": {"provider": "openai", "name": "gpt-5"},
                "tools": {},
                "integrationTools": {},
                "workflows": {"refund": {}},
                "mcpClients": {},
                "scorers": {},
                "skills": {},
                "memory": {"options": {"lastMessages": 20, "semanticRecall": false, "readOnly": false}},
                "changeMessage": "Softer tone"
            })),
        )]
    );
}

#[test]
fn clearing_a_section_is_sent_so_the_server_forgets_it() {
    let session = opened();
    let mut draft = session.draft.clone();
    draft.workflows.clear();
    draft.description.clear();
    draft.memory.enabled = false;
    let body = draft.save_body(&session.saved);
    assert_eq!(body["workflows"], json!({}));
    assert_eq!(body["description"], json!(""));
    assert_eq!(body.get("memory"), Some(&Value::Null));
    assert_eq!(body["autoPublish"], json!(false));
}

#[test]
fn publishing_activates_the_latest_version() {
    let server = agent_server("v2");
    let draft = opened().draft;
    assert_eq!(
        now(publish(&server, "support", &draft, Some("v2"))),
        Ok(Outcome::Done("v2".to_owned()))
    );
    assert_eq!(
        server.writes(),
        [(
            Verb::Post,
            "/api/stored/agents/support/versions/v2/activate".to_owned(),
            None
        )]
    );
    let published = agent_server("v1");
    assert_eq!(
        now(publish(&published, "support", &draft, Some("v1"))),
        Ok(Outcome::Refused(
            "No draft changes to publish. Save a draft first.".to_owned()
        ))
    );
    assert!(published.writes().is_empty());
}

#[test]
fn a_newer_version_stops_the_save_and_keeps_the_edits() {
    let session = opened();
    let mut draft = session.draft.clone();
    draft.name = "Mine".into();
    let server = agent_server("v3");
    assert_eq!(
        send_save(&server, &session, &mut draft, false),
        Ok(Outcome::Conflict)
    );
    assert!(server.writes().is_empty());
    assert_eq!(draft.name, "Mine");
    assert_eq!(
        now(publish(&server, "support", &draft, Some("v2"))),
        Ok(Outcome::Conflict)
    );
    assert!(matches!(
        send_save(&server, &session, &mut draft, true),
        Ok(Outcome::Done(_))
    ));
    assert_eq!(server.writes().len(), 1);
}

#[test]
fn a_server_conflict_is_reported_like_a_newer_version() {
    let session = opened();
    let server = Server::new(|verb, url| match verb {
        Verb::Patch => Err(Failure::http(409, &json!({"error": "changed"}))),
        _ if url.contains("/versions?") => Ok(versions(&[("v2", 2)])),
        _ => Ok(json!({"activeVersionId": "p1"})),
    });
    let mut draft = session.draft.clone();
    assert_eq!(
        send_save(&server, &session, &mut draft, false),
        Ok(Outcome::Conflict)
    );
}

#[test]
fn edits_made_while_saving_survive_and_stay_unsaved() {
    let mut session = opened();
    session.draft.name = "First".into();
    let sent = session.draft.clone();
    session.draft.description = "typed during the save".into();
    session.after_save(&sent, sent.clone(), client::Versions::default());
    assert_eq!(session.draft.description, "typed during the save");
    assert_eq!(session.saved.name, "First");
    assert!(session.is_dirty());
}

#[test]
fn a_failed_save_does_not_create_the_mcp_client_twice() {
    let mut session = opened();
    session.draft.mcp_clients.push(McpClient {
        key: 99,
        id: None,
        name: "Docs".into(),
        description: String::new(),
        servers: json!({}),
        selected: [].into(),
    });
    let server = Server::new(|verb, url| match verb {
        Verb::Patch => Err(Failure::offline("reset")),
        Verb::Get if url.contains("/versions?") => Ok(versions(&[("v2", 2)])),
        Verb::Get => Ok(json!({"activeVersionId": "p1"})),
        _ => Ok(json!({"id": "docs"})),
    });
    let sent = session.draft.clone();
    for _ in 0..2 {
        let mut stored = session.draft.clone();
        assert!(send_save(&server, &session, &mut stored, false).is_err());
        session.adopt_clients(&sent, &stored);
    }
    let created = server
        .writes()
        .iter()
        .filter(|(verb, ..)| *verb == Verb::Post)
        .count();
    assert_eq!(created, 1);
}

#[test]
fn restoring_a_version_loads_it_as_the_newest_draft() {
    let server = agent_server("v3");
    let loaded = now(restore(&server, "support", "v1")).expect("restored");
    assert_eq!(
        server.writes(),
        [(
            Verb::Post,
            "/api/stored/agents/support/versions/v1/restore".to_owned(),
            None
        )]
    );
    let mut session = opened();
    session.draft.name = "Unsaved".into();
    session.viewing = Some(Viewing {
        version: "v1".into(),
        draft: Draft::default(),
    });
    session.reload(loaded);
    assert_eq!(session.base.as_deref(), Some("v3"));
    assert_eq!(session.shown().name, "Support");
    assert!(!session.is_dirty() && session.has_unpublished());
}

#[test]
fn unpublished_or_missing_prompts_stop_every_write() {
    let problem = |details: fn() -> Reply, with_text: bool| {
        let server = Server::new(move |_, _| details());
        let mut draft = ready();
        draft.add_block(BlockBody::Shared("tone".into()), None);
        if !with_text {
            draft.blocks.remove(0);
        }
        let created = now(create(&server, &mut draft));
        assert!(server.writes().is_empty());
        match created {
            Ok(Outcome::Refused(problem)) => problem,
            other => panic!("expected a refusal, got {other:?}"),
        }
    };
    let draft_only: fn() -> Reply = || Ok(json!({"id": "tone", "activeVersionId": null}));
    assert_eq!(
        problem(draft_only, true),
        "Unable to use unpublished referenced prompt block: tone. Publish these prompt blocks and try again."
    );
    assert!(problem(draft_only, false).contains("it would run with an empty prompt"));
    assert_eq!(
        problem(missing, true),
        "Unable to verify referenced prompt block: tone. Resolve these references or try again before continuing."
    );
}

#[test]
fn one_draft_holds_the_edits_of_all_nine_sections() {
    let mut session = Session::create("one");
    session.draft = ready();
    let edits: [(Section, fn(&mut Draft)); 9] = [
        (Section::Information, |draft| draft.name = "Desk".into()),
        (Section::Instructions, |draft| {
            draft.add_block(BlockBody::Text("More".into()), None);
        }),
        (Section::Tools, |draft| {
            draft.tools.insert("search".into(), EntityConfig::default());
        }),
        (Section::Agents, |draft| {
            draft
                .agents
                .insert("billing".into(), EntityConfig::default());
        }),
        (Section::Scorers, |draft| {
            draft.scorers.insert("tone".into(), ScorerConfig::default());
        }),
        (Section::Workflows, |draft| {
            draft
                .workflows
                .insert("refund".into(), EntityConfig::default());
        }),
        (Section::Skills, |draft| {
            draft.skills.insert("policy".into(), SkillConfig::default());
        }),
        (Section::Memory, |draft| draft.memory.enabled = true),
        (Section::Variables, |draft| {
            draft.variables.push(named(50, "tier"));
            draft.sync_schema();
        }),
    ];
    let mut at = Some(Section::Information);
    for (section, edit) in edits {
        assert_eq!(at, Some(section));
        edit(&mut session.draft);
        at = section.next();
    }
    assert_eq!(at, None);
    let summaries = Section::ALL.map(|section| section.summary(session.shown()));
    assert_eq!(
        summaries,
        [
            "Desk",
            "2 blocks",
            "1 tool",
            "1 agent",
            "1 scorer",
            "1 workflow",
            "1 skill",
            "Enabled",
            "1 variable"
        ]
    );
    assert!(session.is_dirty());
}

#[test]
fn navigation_requires_identity_and_instructions() {
    let mut draft = Draft::default();
    assert!(!Section::required_done(&draft));
    draft = ready();
    assert!(Section::required_done(&draft));
    draft.model.provider.clear();
    assert!(!Section::required_done(&draft));
    draft.model.provider = "openai".into();
    draft.blocks[0].body = BlockBody::Text(" ".into());
    assert!(!Section::required_done(&draft));
}

#[test]
fn section_addresses_round_trip_through_the_router() {
    for agent in [None, Some("support desk".to_owned())] {
        for section in Section::ALL {
            let place = Place {
                project: "one".into(),
                agent: agent.clone(),
                section,
                version: None,
            };
            let route = place.route();
            assert_eq!(
                Route::from_str(&route.to_string()).ok(),
                Some(route.clone())
            );
            let segments = match route {
                Route::CreateAgent { section, .. } | Route::EditAgent { section, .. } => section,
                other => panic!("{other} left the editor"),
            };
            assert_eq!(Section::parse(&segments), Some(section));
        }
    }
    for address in ["/cms/agents/create", "/cms/agents/a1/edit"] {
        let route = Route::from_str(address).unwrap_or_else(|error| panic!("{address}: {error}"));
        assert!(
            matches!(&route, Route::CreateAgent { section, project: None } | Route::EditAgent { section, project: None, .. } if Section::parse(section) == Some(Section::Information)),
            "{address} became {route:?}"
        );
    }
    assert_eq!(Section::parse(&["nothing".to_owned()]), None);
}

#[test]
fn another_project_clears_the_draft_only_after_confirmation() {
    let mut session = Session::create("one");
    session.draft = ready();
    assert_eq!(
        session.request_project("two"),
        ProjectChange::NeedsConfirmation
    );
    assert_eq!(session.project, "one");
    assert_eq!(session.draft.name, "Support");
    assert_eq!(session.request_project("one"), ProjectChange::Same);
    assert!(!session.confirm_project());
    assert_eq!(session.draft.name, "Support");

    assert_eq!(
        session.request_project("two"),
        ProjectChange::NeedsConfirmation
    );
    assert!(session.confirm_project());
    assert_eq!(session, Session::create("two"));
    assert_eq!(session.request_project("three"), ProjectChange::Switched);
}

type Spoiled = (Section, &'static str, &'static str, fn(&mut Draft));

#[test]
fn every_section_reports_its_own_problems() {
    let cases: [Spoiled; 11] = [
        (Section::Information, "name", "Name is required", |draft| {
            draft.name = " ".into();
        }),
        (
            Section::Information,
            "name",
            "Name must be 100 characters or less",
            |draft| draft.name = "é".repeat(101),
        ),
        (
            Section::Information,
            "description",
            "Description must be 500 characters or less",
            |draft| draft.description = long(),
        ),
        (
            Section::Information,
            "provider",
            "Provider is required",
            |draft| draft.model.provider.clear(),
        ),
        (
            Section::Information,
            "model",
            "Model is required",
            |draft| draft.model.name.clear(),
        ),
        (
            Section::Instructions,
            "instructions",
            "Instructions are required",
            |draft| draft.blocks[0].body = BlockBody::Text("\n".into()),
        ),
        (
            Section::Tools,
            "entity",
            "The description of search must be 500 characters or less",
            |draft| {
                draft.tools.insert("search".into(), wordy());
            },
        ),
        (
            Section::Agents,
            "entity",
            "The description of billing must be 500 characters or less",
            |draft| {
                draft.agents.insert("billing".into(), wordy());
            },
        ),
        (
            Section::Workflows,
            "entity",
            "The description of refund must be 500 characters or less",
            |draft| {
                draft.workflows.insert("refund".into(), wordy());
            },
        ),
        (
            Section::Scorers,
            "rate",
            "Sample Rate for tone must be between 0 and 1",
            |draft| {
                let scorer = ScorerConfig {
                    rate: Some(1.5),
                    ..ScorerConfig::default()
                };
                draft.scorers.insert("tone".into(), scorer);
            },
        ),
        (
            Section::Memory,
            "memory",
            "Semantic recall requires both vector and embedder to be configured",
            |draft| {
                draft.memory.enabled = true;
                draft.memory.semantic_recall = Some(true);
            },
        ),
    ];
    assert!(ready().problems().is_empty());
    for (section, field, message, spoil) in cases {
        let mut session = Session::create("one");
        session.draft = ready();
        spoil(&mut session.draft);
        let message = message.to_owned();
        assert_eq!(
            session.draft.problems(),
            [(section, field, message.clone())]
        );
        assert_eq!(session.first_problem(), Some((section, message.clone())));
        assert_eq!(session.problem(section, field), Some(message));
    }
    let mut draft = ready();
    draft.variables = vec![named(1, "tier"), named(2, "tier")];
    assert!(matches!(
        draft.problems().as_slice(),
        [(Section::Variables, ..)]
    ));
}

#[test]
fn a_skill_folder_is_named_after_the_skill() {
    let files = skill_files("Refund Policy!", "# Rules");
    assert_eq!(files[0]["name"], json!("refund-policy"));
    assert_eq!(
        files[0]["children"][0],
        json!({"id": "skill-md", "name": "SKILL.md", "type": "file", "content": "# Rules"})
    );
    assert_eq!(skill_files("!!", "")[0]["name"], json!("untitled"));
}

#[test]
fn skill_versions_and_pins_survive_a_round_trip() {
    let mut raw = stored_agent();
    raw["skills"] = json!({"policy": {"description": "Rules", "pin": "s3", "strategy": "latest"}, "live": {"strategy": "live"}});
    let draft = Draft::from_agent(&raw).expect("read");
    assert!(draft.problems().is_empty());
    assert_eq!(draft.save_body(&draft)["skills"], raw["skills"]);
    raw["skills"]["live"]["strategy"] = json!("sometimes");
    assert!(Draft::from_agent(&raw).is_err());
}

#[test]
fn failures_explain_what_happened() {
    assert_eq!(
        Failure::http(403, &Value::Null).message,
        "You do not have permission to do this."
    );
    assert_eq!(
        Failure::http(409, &json!({"error": "Taken"})).message,
        "Taken"
    );
    assert!(
        Failure::offline("reset")
            .message
            .contains("Connection lost")
    );
    assert!(matches!(
        now(load(&Server::new(|_, _| missing()), "gone")),
        Err(Failure {
            status: Some(404),
            ..
        })
    ));
}

#[derive(Clone, PartialEq, Props)]
struct PickerFixtureProps {
    raw: Value,
    initial_page: usize,
}

#[component]
fn PickerFixture(props: PickerFixtureProps) -> Element {
    let page = use_signal(|| props.initial_page);
    let search = use_signal(String::new);
    use_context_provider(|| page);
    use_context_provider(|| search);
    rsx! {
        PromptPickerView {
            raw: props.raw,
            page,
            search,
            on_pick: move |_| {},
            on_close: move |()| {},
        }
    }
}

struct TextInput(String);

impl HasFileData for TextInput {
    fn files(&self) -> Vec<FileData> {
        Vec::new()
    }
}

impl HasFormData for TextInput {
    fn value(&self) -> String {
        self.0.clone()
    }

    fn valid(&self) -> bool {
        true
    }

    fn values(&self) -> Vec<(String, FormValue)> {
        Vec::new()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn picker_search_listener(dom: &VirtualDom) -> ListenerCallback {
    fn visit(dom: &VirtualDom, vnode: &VNode, node: &TemplateNode) -> Option<ListenerCallback> {
        match node {
            TemplateNode::Element {
                tag,
                attrs,
                children,
                ..
            } => {
                if *tag == "input"
                    && attrs.iter().any(|attribute| {
                        matches!(
                            attribute,
                            dioxus::core::TemplateAttribute::Static {
                                name: "placeholder",
                                value: "Search prompt blocks",
                                ..
                            }
                        )
                    })
                {
                    return vnode.dynamic_attrs.iter().flatten().find_map(|attribute| {
                        (attribute.name == "oninput")
                            .then(|| match &attribute.value {
                                AttributeValue::Listener(listener) => Some(listener.clone()),
                                _ => None,
                            })
                            .flatten()
                    });
                }
                children.iter().find_map(|child| visit(dom, vnode, child))
            }
            TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                DynamicNode::Fragment(fragment) => fragment.iter().find_map(|child| {
                    child
                        .template
                        .roots
                        .iter()
                        .find_map(|node| visit(dom, child, node))
                }),
                DynamicNode::Component(component) => {
                    component.mounted_scope(*id, vnode, dom).and_then(|scope| {
                        let child = scope.root_node();
                        child
                            .template
                            .roots
                            .iter()
                            .find_map(|node| visit(dom, child, node))
                    })
                }
                _ => None,
            },
            TemplateNode::Text { .. } => None,
        }
    }

    let root = dom.base_scope().root_node();
    root.template
        .roots
        .iter()
        .find_map(|node| visit(dom, root, node))
        .expect("the picker search input is rendered")
}

fn search_picker(dom: &VirtualDom, value: &str) {
    let listener = picker_search_listener(dom);
    dom.in_runtime(|| {
        let data: Rc<dyn Any> = Rc::new(FormData::new(TextInput(value.to_owned())));
        listener.call(Event::new(data, true));
    });
}

fn picker_text(dom: &VirtualDom) -> String {
    fn visit(dom: &VirtualDom, vnode: &VNode, node: &TemplateNode, text: &mut String) {
        match node {
            TemplateNode::Text { text: value } => text.push_str(value),
            TemplateNode::Element { children, .. } => {
                for child in children.iter() {
                    visit(dom, vnode, child, text);
                }
            }
            TemplateNode::Dynamic { id } => match &vnode.dynamic_nodes[*id] {
                DynamicNode::Text(value) => text.push_str(&value.value),
                DynamicNode::Fragment(fragment) => {
                    for child in fragment {
                        for node in child.template.roots.iter() {
                            visit(dom, child, node, text);
                        }
                    }
                }
                DynamicNode::Component(component) => {
                    if let Some(scope) = component.mounted_scope(*id, vnode, dom) {
                        let child = scope.root_node();
                        for node in child.template.roots.iter() {
                            visit(dom, child, node, text);
                        }
                    }
                }
                DynamicNode::Placeholder(_) => {}
            },
        }
    }

    let root = dom.base_scope().root_node();
    let mut text = String::new();
    for node in root.template.roots.iter() {
        visit(dom, root, node, &mut text);
    }
    text
}

#[test]
fn picker_search_distinguishes_no_matches_and_returns_to_the_first_page() {
    let mut dom = VirtualDom::new_with_props(
        PickerFixture,
        PickerFixtureProps {
            raw: json!({
                "promptBlocks": [{"id": "tone", "name": "Tone", "description": "Be kind"}],
                "hasMore": true
            }),
            initial_page: 1,
        },
    );
    dom.rebuild_in_place();
    let page = dom.in_scope(dom.base_scope().id(), || use_context::<Signal<usize>>());
    assert_eq!(*page.peek(), 1);
    search_picker(&dom, "nothing");
    dom.render_immediate_to_vec();
    assert_eq!(*page.peek(), 0);
    let text = picker_text(&dom);
    assert!(text.contains("No matching prompt blocks"));
    assert!(!text.contains("No prompt blocks available"));
}

#[test]
fn picker_empty_collection_changes_to_no_matches_when_searched() {
    let mut dom = VirtualDom::new_with_props(
        PickerFixture,
        PickerFixtureProps {
            raw: json!({"promptBlocks": [], "hasMore": false}),
            initial_page: 0,
        },
    );
    dom.rebuild_in_place();
    assert!(picker_text(&dom).contains("No prompt blocks available"));
    search_picker(&dom, "nothing");
    dom.render_immediate_to_vec();
    let text = picker_text(&dom);
    assert!(text.contains("No matching prompt blocks"));
    assert!(!text.contains("No prompt blocks available"));
}

#[test]
fn lists_are_read_from_arrays_and_registries() {
    let listed = read_choices(&json!({"agents": [{"id": "a", "name": "Alpha"}]}), "agents");
    assert_eq!(listed[0].name, "Alpha");
    let registry = read_choices(
        &json!({"tone": {"scorer": {"config": {"name": "Tone", "description": "Checks tone"}}}}),
        "scorers",
    );
    assert_eq!(
        (registry[0].id.as_str(), registry[0].name.as_str()),
        ("tone", "Tone")
    );
}
