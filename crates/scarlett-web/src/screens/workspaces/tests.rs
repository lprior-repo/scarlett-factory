use std::cell::RefCell;
use std::rc::Rc;

use dioxus::{core::Mutation, prelude::*};

use super::*;
use terminal::*;
use workspace::*;

#[component]
fn ElementFixture(element: Element) -> Element {
    element
}

fn texts(mutations: dioxus::core::Mutations) -> Vec<String> {
    mutations
        .edits
        .into_iter()
        .filter_map(|edit| match edit {
            Mutation::CreateTextNode { value, .. } | Mutation::SetText { value, .. } => Some(value),
            _ => None,
        })
        .collect()
}

fn element_texts(element: Element) -> Vec<String> {
    texts(
        VirtualDom::new_with_props(ElementFixture, ElementFixtureProps { element })
            .rebuild_to_vec(),
    )
}

#[test]
fn terminal_offers_exact_project_subprotocols() {
    assert_eq!(
        api::project_subprotocols("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        [
            "scarlett.v1".to_owned(),
            "scarlett.project.01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
        ]
    );
    assert_eq!(api::validate_reply_protocol("scarlett.v1"), Ok(()));
    assert!(api::validate_reply_protocol("scarlett.project.01ARZ3NDEKTSV4RRFFQ69G5FAV").is_err());
    assert!(api::validate_reply_protocol("").is_err());
}

#[test]
fn terminal_requires_a_project() {
    assert!(api::required_project(None).is_err());
    assert!(api::required_project(Some(" ")).is_err());
    assert_eq!(
        api::required_project(Some("project-one")).unwrap(),
        "project-one"
    );
}

#[test]
fn terminal_preflight_uses_the_http_project_header_without_credentials_in_the_url() {
    assert_eq!(
        api::terminal_preflight_url("run/one"),
        "/api/v1/runs/run%2Fone/terminal?preflight"
    );
}

#[test]
fn terminal_failures_distinguish_authorization_protocol_and_network() {
    for (status, recoverable) in [
        (401, false),
        (403, false),
        (404, false),
        (400, false),
        (408, true),
        (429, true),
        (500, true),
        (503, true),
    ] {
        let failure = connection_failure(&ClientError::http(status, None));
        assert_eq!(failure.recoverable, recoverable, "{status}");
        assert!(
            failure.message.contains(&status.to_string()),
            "{status}: {}",
            failure.message
        );
    }
    let unauthorized = connection_failure(&ClientError::http(401, None));
    assert!(unauthorized.message.contains("Sign in again"));
    let denied = connection_failure(&ClientError::http(403, None));
    assert!(denied.message.contains("denied"));
    let missing = connection_failure(&ClientError::http(404, None));
    assert!(missing.message.contains("not found"));
    let unavailable = connection_failure(&ClientError::http(
        409,
        Some("No terminal sandbox is available for this run.".to_owned()),
    ));
    assert!(!unavailable.recoverable);
    assert!(unavailable.message.contains("No terminal sandbox"));
    let unsupported = connection_failure(&ClientError::http(501, None));
    assert!(!unsupported.recoverable);
    assert!(unsupported.message.contains("does not support"));
    let network = connection_failure(&ClientError::transport("socket closed".to_owned()));
    assert!(network.recoverable);
    assert_eq!(network.message, "Terminal network connection was interrupted.");
    let protocol = protocol_error();
    assert!(!protocol.recoverable);
    assert!(protocol.message.contains("protocol"));
}

#[test]
fn terminal_url_has_no_project_or_token_query() {
    let url = sandbox::terminal_ws_url("localhost:8080", true, "run/one");
    assert_eq!(url, "wss://localhost:8080/api/v1/runs/run%2Fone/terminal");
    assert!(!url.contains("project="));
    assert!(!url.contains('?'));
    assert_eq!(
        resize_message(80, 24),
        r#"{"type":"resize","cols":80,"rows":24}"#
    );
    assert_eq!(close_message(), r#"{"type":"close"}"#);
    assert_eq!(
        parse_server_message(r#"{"type":"error","message":"failed"}"#),
        Some(ServerMessage::Error {
            message: Some("failed".to_owned())
        })
    );
    assert_eq!(
        apply_server_message(TerminalStatus::Connecting, &ServerMessage::Ready),
        (TerminalStatus::Connected, None)
    );
    assert_eq!(
        socket_closed(TerminalStatus::Connected, false),
        (TerminalStatus::Closed, None)
    );
    assert_eq!(
        socket_closed(TerminalStatus::Error, true),
        (TerminalStatus::Error, None)
    );
    assert_eq!(
        socket_closed(TerminalStatus::Connecting, false),
        (TerminalStatus::Error, Some(socket_error()))
    );
    assert_eq!(
        socket_closed(TerminalStatus::Connected, true),
        (TerminalStatus::Error, Some(socket_error()))
    );
    assert_eq!(
        apply_server_message(TerminalStatus::Connected, &ServerMessage::Unauthorized),
        (
            TerminalStatus::Error,
            Some(TerminalFailure {
                message: "Terminal authentication expired (401). Sign in again.".to_owned(),
                recoverable: false,
            })
        )
    );
    assert_eq!(
        terminal_emulator::encode_key(&Key::Enter, Modifiers::empty(), false),
        Some(vec![b'\r'])
    );
    assert_eq!(
        terminal_emulator::encode_key(&Key::ArrowUp, Modifiers::empty(), false),
        Some(b"\x1b[A".to_vec())
    );
    assert_eq!(
        terminal_emulator::encode_key(&Key::F1, Modifiers::empty(), false),
        Some(b"\x1bOP".to_vec())
    );
}

#[test]
fn registry_preview_and_install_use_the_same_skill_slug() {
    let skill = skills::RegistrySkill {
        id: "pdf".into(),
        name: "result-name".into(),
        installs: 0.0,
        top_source: "acme/skills/category.pdf".into(),
    };
    let source = skills::skill_repository(&skill).unwrap();
    assert_eq!(source.skill_name, "category.pdf");
    assert_eq!(
        workspace_actions::preview_source(&skill.top_source, &skill.name),
        Some(("acme".into(), "skills".into(), source.skill_name))
    );
}

#[test]
fn registry_preview_and_install_send_matching_requests_and_reject_invalid_sources() {
    futures::executor::block_on(async {
        let api = Arc::new(UnavailableWorkspace::default());
        let skill = skills::RegistrySkill {
            id: "pdf".into(),
            name: "result-name".into(),
            installs: 0.0,
            top_source: "acme/skills/category.pdf".into(),
        };
        let expected = vec![(
            "workspace".to_owned(),
            "acme".to_owned(),
            "skills".to_owned(),
            "category.pdf".to_owned(),
        )];
        let preview = workspace_actions::preview_registry_skill(
            api.clone(),
            "workspace".into(),
            skill.clone(),
        )
        .await;
        assert_eq!(preview, Ok(Some("preview".to_owned())));
        let installed =
            workspace_actions::install_registry_skill(api.clone(), "workspace".into(), skill).await;
        assert_eq!(
            installed.map(|result| result.skill_name),
            Ok("category.pdf".into())
        );
        assert_eq!(*api.previews.lock().unwrap(), expected);
        assert_eq!(*api.installs.lock().unwrap(), expected);

        let invalid = skills::RegistrySkill {
            top_source: "not-a-registry-source".into(),
            ..skills::RegistrySkill::default()
        };
        assert!(
            workspace_actions::preview_registry_skill(
                api.clone(),
                "workspace".into(),
                invalid.clone(),
            )
            .await
            .is_err()
        );
        assert!(
            workspace_actions::install_registry_skill(api.clone(), "workspace".into(), invalid)
                .await
                .is_err()
        );
        assert_eq!(api.previews.lock().unwrap().len(), 1);
        assert_eq!(api.installs.lock().unwrap().len(), 1);
    });
}

#[test]
fn terminal_new_tab_url_preserves_project_identity() {
    assert_eq!(
        routes::terminal_full_path("wf/one", "run one", Some("project/one")),
        "/workflows/wf%2Fone/runs/run%20one/terminal/full?project=project%2Fone"
    );
    assert_eq!(
        routes::terminal_full_path("wf", "run", None),
        "/workflows/wf/runs/run/terminal/full"
    );
}

#[test]
fn terminal_sends_each_grid_size_once_after_connecting() {
    let size = terminal_dimensions(640.0, 384.0);
    assert_eq!(size, (80, 24));
    assert!(!should_send_resize(TerminalStatus::Connecting, None, size));
    assert!(should_send_resize(TerminalStatus::Connected, None, size));
    assert!(!should_send_resize(
        TerminalStatus::Connected,
        Some(size),
        size
    ));
    assert!(should_send_resize(
        TerminalStatus::Connected,
        Some(size),
        (81, 24)
    ));
}

#[test]
fn workspace_page_and_permissions_cover_visible_states() {
    assert_eq!(page_state(None), WorkspacePage::Loading);
    let unauthorized = Err(ClientError::http(401, None));
    assert_eq!(
        page_state(Some(&unauthorized)),
        WorkspacePage::SessionExpired
    );
    let forbidden = Err(ClientError::http(403, None));
    assert_eq!(
        page_state(Some(&forbidden)),
        WorkspacePage::PermissionDenied
    );
    let unsupported = Err(ClientError::http(501, None));
    assert_eq!(page_state(Some(&unsupported)), WorkspacePage::NotSupported);
    assert_eq!(
        page_state(Some(&Ok(Vec::<Workspace>::new()))),
        WorkspacePage::Empty
    );
    let read_only = WorkspaceInfo {
        safety: workspace::WorkspaceSafety { read_only: true },
        ..WorkspaceInfo::default()
    };
    let permissions = workspace_permissions(&read_only, true, true, true);
    assert!(!permissions.can_write);
    assert!(!permissions.can_remove);
    assert!(!permissions.can_manage_skills);
    assert!(permissions.can_search);
}

#[test]
fn workspace_capabilities_decode_exact_server_keys() {
    let info: WorkspaceInfo = serde_json::from_value(serde_json::json!({
        "id": "workspace-a",
        "name": "Workspace",
        "isWorkspaceConfigured": true,
        "status": "ready",
        "capabilities": {
            "hasFilesystem": true,
            "hasDynamicFilesystem": false,
            "hasSandbox": true,
            "canBM25": true,
            "canVector": true,
            "canHybrid": false,
            "hasSkills": true
        },
        "safety": {"readOnly": false}
    }))
    .unwrap();
    assert!(info.capabilities.has_filesystem);
    assert!(!info.capabilities.has_dynamic_filesystem);
    assert!(info.capabilities.has_skills);
    assert!(info.capabilities.can_bm25);
    assert!(info.capabilities.can_vector);
}

#[test]
fn workspace_file_formats_and_tree_keys_follow_contract() {
    assert_eq!(file_kind("photo.PNG", None, ""), FileKind::Image);
    assert_eq!(file_kind("movie.mp4", None, ""), FileKind::Video);
    assert_eq!(file_kind("README.md", None, ""), FileKind::Markdown);
    assert_eq!(file_kind("data.json", None, ""), FileKind::Json);
    assert_eq!(file_kind("data.bin", None, "a\0b"), FileKind::Binary);
    assert_eq!(format_file_size(1536), "1.5 KB");
    let root = vec![WorkspaceItem {
        name: "docs".to_owned(),
        kind: "directory".to_owned(),
        size: None,
        mount: None,
    }];
    let mut expanded = std::collections::BTreeSet::new();
    let mut rows = visible_rows(&root, &expanded, &Default::default());
    assert_eq!(rows[0].path, "docs");
    assert_eq!(
        move_tree_cursor(&rows, 0, "ArrowRight", &mut expanded),
        Some(0)
    );
    assert!(expanded.contains("docs"));
    let children = vec![WorkspaceItem {
        name: "guide.md".to_owned(),
        kind: "file".to_owned(),
        size: Some(12),
        mount: None,
    }];
    let listings = std::collections::BTreeMap::from([("docs".to_owned(), children)]);
    rows = visible_rows(&root, &expanded, &listings);
    assert!(rows[0].expanded);
    assert_eq!(rows[1].path, "docs/guide.md");
    assert_eq!(rows[1].depth, 2);
    assert_eq!(
        move_tree_cursor(&rows, 0, "ArrowLeft", &mut expanded),
        Some(0)
    );
    assert!(!expanded.contains("docs"));
}

#[test]
fn workspace_errors_keep_server_details_with_status_fallbacks() {
    let conflict = ClientError::http(409, None);
    assert_eq!(
        describe_workspace_error(&conflict, "Could not load files."),
        "The workspace path conflicts with existing contents."
    );
    let too_large = ClientError::http(413, Some("File exceeds the workspace limit".to_owned()));
    assert_eq!(
        mutation_error(&too_large),
        "File exceeds the workspace limit"
    );
    let forbidden = ClientError::http(403, None);
    assert_eq!(
        mutation_error(&forbidden),
        "You don't have permission to access this workspace."
    );
}

#[test]
fn sandbox_preview_limits_and_network_states_are_consumable() {
    assert!(matches!(
        sandbox::declared_preview(Some(256 * 1024 + 1)),
        Some(sandbox::FilePreview::TooLarge(_))
    ));
    assert_eq!(sandbox::classify_preview(b""), sandbox::FilePreview::Empty);
    assert_eq!(
        sandbox::classify_preview(b"a\0b"),
        sandbox::FilePreview::Binary
    );
    assert_eq!(
        sandbox::classify_preview(b"hello"),
        sandbox::FilePreview::Text("hello".to_owned())
    );
    assert_eq!(
        sandbox::network_description(Some(&sandbox::NetworkPolicy::Cidr {
            cidr_allow_list: sandbox::CidrAllowList {
                cidrs: vec!["10.0.0.0/8".to_owned()]
            }
        })),
        (
            "CIDR allow list".to_owned(),
            Some(("Allowed CIDRs", "10.0.0.0/8".to_owned()))
        )
    );
}

#[test]
fn workspace_loading_and_retry_render_consumer_text() {
    let loading = element_texts(loading_state("Loading files…"));
    assert!(loading.iter().any(|text| text.contains("Loading files…")));
    let error = element_texts(error_state(
        "Failed to load files",
        "Could not load files.",
        None::<fn(Event<MouseData>)>,
    ));
    assert!(
        error
            .iter()
            .any(|text| text.contains("Failed to load files"))
    );
    assert!(
        error
            .iter()
            .any(|text| text.contains("Could not load files."))
    );
}

thread_local! {
    static FIXTURE_PROJECT: RefCell<Option<Signal<Option<String>>>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct FakeTransport {
    calls: std::sync::Mutex<Vec<(String, Option<String>)>>,
    sockets: std::sync::Mutex<Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
}

impl PartialEq for FakeTransport {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

struct FakeSocket {
    closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl TerminalSocket for FakeSocket {
    fn send(&mut self, _frame: TerminalFrame) -> Result<(), ClientError> {
        Ok(())
    }

    fn close(&mut self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

impl terminal::TerminalApi for FakeTransport {
    fn connect<'a>(
        &'a self,
        run_id: &'a str,
        project_id: Option<&'a str>,
        _events: TerminalEvents,
    ) -> terminal::BoxFuture<'a, Result<TerminalSocketBox, TerminalConnectError>> {
        self.calls
            .lock()
            .unwrap()
            .push((run_id.to_owned(), project_id.map(str::to_owned)));
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.sockets.lock().unwrap().push(closed.clone());
        let socket = TerminalSocketBox(Rc::new(RefCell::new(FakeSocket { closed })));
        Box::pin(async move { Ok(socket) })
    }
}

struct UnavailableSandbox;

impl api::SandboxApi for UnavailableSandbox {
    fn details<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> api::BoxFuture<'a, Result<Option<SandboxDetails>, ClientError>> {
        Box::pin(async { Ok(None) })
    }

    fn services<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> api::BoxFuture<'a, Result<Vec<SandboxService>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn files<'a>(
        &'a self,
        _run_id: &'a str,
        _path: &'a str,
    ) -> api::BoxFuture<'a, Result<Vec<SandboxFileEntry>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn file<'a>(
        &'a self,
        _run_id: &'a str,
        _path: &'a str,
    ) -> api::BoxFuture<'a, Result<Vec<u8>, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
    }

    fn preview<'a>(
        &'a self,
        _run_id: &'a str,
        _port: u16,
    ) -> api::BoxFuture<'a, Result<String, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
    }

    fn vnc<'a>(&'a self, _run_id: &'a str) -> api::BoxFuture<'a, Result<VncPreview, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
    }

    fn access_command<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> api::BoxFuture<'a, Result<String, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
    }
}

#[derive(Default)]
struct UnavailableWorkspace {
    previews: std::sync::Mutex<Vec<(String, String, String, String)>>,
    installs: std::sync::Mutex<Vec<(String, String, String, String)>>,
}

impl api::WorkspaceApi for UnavailableWorkspace {
    fn list<'a>(&'a self) -> api::BoxFuture<'a, Result<Vec<Workspace>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn info<'a>(&'a self, _id: &'a str) -> api::BoxFuture<'a, Result<WorkspaceInfo, ClientError>> {
        Box::pin(async { Ok(WorkspaceInfo::default()) })
    }

    fn directory<'a>(
        &'a self,
        _id: &'a str,
        _path: &'a str,
    ) -> api::BoxFuture<'a, Result<Vec<WorkspaceItem>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn read<'a>(
        &'a self,
        _id: &'a str,
        _path: &'a str,
        _encoding: Option<&'a str>,
    ) -> api::BoxFuture<'a, Result<WorkspaceFile, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
    }

    fn mkdir<'a>(
        &'a self,
        _id: &'a str,
        _path: &'a str,
    ) -> api::BoxFuture<'a, Result<(), ClientError>> {
        Box::pin(async { Ok(()) })
    }

    fn delete<'a>(
        &'a self,
        _id: &'a str,
        _path: &'a str,
    ) -> api::BoxFuture<'a, Result<(), ClientError>> {
        Box::pin(async { Ok(()) })
    }

    fn search<'a>(
        &'a self,
        _id: &'a str,
        _query: &'a str,
    ) -> api::BoxFuture<'a, Result<Vec<WorkspaceSearchResult>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn search_skills<'a>(
        &'a self,
        _id: &'a str,
        _query: &'a str,
    ) -> api::BoxFuture<'a, Result<Vec<SkillSearchResult>, ClientError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn skills<'a>(
        &'a self,
        _id: &'a str,
    ) -> api::BoxFuture<'a, Result<super::skills::WorkspaceSkills, ClientError>> {
        Box::pin(async { Ok(super::skills::WorkspaceSkills::default()) })
    }

    fn skills_sh_search<'a>(
        &'a self,
        _id: &'a str,
        _query: &'a str,
        _limit: u32,
    ) -> api::BoxFuture<'a, Result<super::skills::RegistrySkills, ClientError>> {
        Box::pin(async { Ok(super::skills::RegistrySkills::default()) })
    }

    fn skills_sh_popular<'a>(
        &'a self,
        _id: &'a str,
        _limit: u32,
        _offset: u32,
    ) -> api::BoxFuture<'a, Result<super::skills::RegistrySkills, ClientError>> {
        Box::pin(async { Ok(super::skills::RegistrySkills::default()) })
    }

    fn skills_sh_preview<'a>(
        &'a self,
        id: &'a str,
        owner: &'a str,
        repo: &'a str,
        skill_name: &'a str,
    ) -> api::BoxFuture<'a, Result<String, ClientError>> {
        self.previews.lock().unwrap().push((
            id.to_owned(),
            owner.to_owned(),
            repo.to_owned(),
            skill_name.to_owned(),
        ));
        Box::pin(async { Ok("preview".to_owned()) })
    }

    fn skills_sh_install<'a>(
        &'a self,
        id: &'a str,
        owner: &'a str,
        repo: &'a str,
        skill_name: &'a str,
    ) -> api::BoxFuture<'a, Result<super::skills::SkillInstallResult, ClientError>> {
        let installed_name = skill_name.to_owned();
        self.installs.lock().unwrap().push((
            id.to_owned(),
            owner.to_owned(),
            repo.to_owned(),
            installed_name.clone(),
        ));
        Box::pin(async {
            Ok(super::skills::SkillInstallResult {
                success: true,
                skill_name: installed_name,
                installed_path: None,
                files_written: None,
            })
        })
    }

    fn skills_sh_update<'a>(
        &'a self,
        _id: &'a str,
        _skill_name: Option<&'a str>,
    ) -> api::BoxFuture<'a, Result<super::skills::SkillUpdates, ClientError>> {
        Box::pin(async { Ok(super::skills::SkillUpdates::default()) })
    }

    fn skills_sh_remove<'a>(
        &'a self,
        _id: &'a str,
        _skill_name: &'a str,
    ) -> api::BoxFuture<'a, Result<super::skills::SkillInstallResult, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
    }
}

#[component]
fn TerminalFixture(transport: Arc<FakeTransport>, initial_project: Option<String>) -> Element {
    let selected_project = use_signal(|| initial_project.clone());
    FIXTURE_PROJECT.with(|slot| *slot.borrow_mut() = Some(selected_project));
    TerminalScreen(terminal::TerminalScreenProps {
        registration: registration(
            Arc::new(UnavailableSandbox),
            Arc::new(UnavailableWorkspace::default()),
            transport,
            None,
        ),
        project_id: selected_project.read().clone(),
        run_id: "run-one".to_owned(),
        workflow_id: None,
        leading: None,
        chromeless: false,
    })
}

fn settle(dom: &mut VirtualDom) {
    for _ in 0..8 {
        dom.render_immediate_to_vec();
        dom.process_events();
    }
}

#[test]
fn terminal_does_not_connect_without_a_project() {
    let transport = Arc::new(FakeTransport::default());
    let mut dom = VirtualDom::new_with_props(
        TerminalFixture,
        TerminalFixtureProps {
            transport: transport.clone(),
            initial_project: None,
        },
    );
    dom.rebuild_in_place();
    let mut text = Vec::new();
    for _ in 0..8 {
        text.extend(texts(dom.render_immediate_to_vec()));
        dom.process_events();
    }
    assert!(transport.calls.lock().unwrap().is_empty());
    assert!(
        text.iter()
            .any(|text| text.contains("Choose a project before opening the terminal.")),
        "rendered text: {text:?}"
    );
}

#[test]
fn changing_terminal_project_closes_the_old_socket_and_connects_the_new_one() {
    let transport = Arc::new(FakeTransport::default());
    let mut dom = VirtualDom::new_with_props(
        TerminalFixture,
        TerminalFixtureProps {
            transport: transport.clone(),
            initial_project: Some("project-one".to_owned()),
        },
    );
    dom.rebuild_in_place();
    settle(&mut dom);
    let mut selected_project = FIXTURE_PROJECT.with(|slot| slot.borrow().expect("fixture signal"));
    selected_project.set(Some("project-two".to_owned()));
    settle(&mut dom);
    assert_eq!(
        transport.calls.lock().unwrap().as_slice(),
        [
            ("run-one".to_owned(), Some("project-one".to_owned())),
            ("run-one".to_owned(), Some("project-two".to_owned())),
        ]
    );
    let sockets = transport.sockets.lock().unwrap().clone();
    assert_eq!(sockets.len(), 2);
    assert!(sockets[0].load(std::sync::atomic::Ordering::SeqCst));
    assert!(!sockets[1].load(std::sync::atomic::Ordering::SeqCst));
}

fn valid_sandbox_details_json() -> serde_json::Value {
    serde_json::json!({
        "sandbox": {
            "provider": "docker",
            "runtime": {
                "id": "runtime-1",
                "working_directory": "/work",
                "repo_cloned": true,
                "clone_origin_url": "https://example.com/repo.git",
                "clone_branch": "main"
            },
            "image": null,
            "snapshot": null,
            "ready_duration_ms": 120,
            "retained": false
        },
        "status": {
            "id": "sandbox-1",
            "state": "running",
            "provider_state": "running",
            "region": "local",
            "labels": {},
            "resources": null,
            "network": null
        }
    })
}

#[test]
fn sandbox_payloads_reject_missing_required_fields() {
    let empty = serde_json::json!({});
    assert!(serde_json::from_value::<SandboxDetails>(empty.clone()).is_err());
    assert!(serde_json::from_value::<Sandbox>(empty.clone()).is_err());
    assert!(serde_json::from_value::<SandboxRuntime>(empty.clone()).is_err());
    assert!(serde_json::from_value::<SandboxStatus>(empty.clone()).is_err());
    assert!(serde_json::from_value::<SandboxService>(empty.clone()).is_err());
    assert!(serde_json::from_value::<VncPreview>(empty.clone()).is_err());
    assert!(serde_json::from_value::<SandboxFileEntry>(empty).is_err());

    let details = valid_sandbox_details_json();
    for key in ["sandbox", "status"] {
        let mut payload = details.clone();
        payload.as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<SandboxDetails>(payload).is_err(),
            "missing {key} must be rejected"
        );
    }
    for key in ["provider", "runtime"] {
        let mut payload = details.clone();
        payload["sandbox"].as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<SandboxDetails>(payload).is_err(),
            "missing sandbox.{key} must be rejected"
        );
    }
    for key in ["id", "working_directory"] {
        let mut payload = details.clone();
        payload["sandbox"]["runtime"]
            .as_object_mut()
            .unwrap()
            .remove(key);
        assert!(
            serde_json::from_value::<SandboxDetails>(payload).is_err(),
            "missing runtime.{key} must be rejected"
        );
    }
    for key in ["id", "state"] {
        let mut payload = details.clone();
        payload["status"].as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<SandboxDetails>(payload).is_err(),
            "missing status.{key} must be rejected"
        );
    }

    for key in ["port", "addresses", "processes", "preview_supported"] {
        let mut payload = serde_json::json!({
            "port": 3000,
            "addresses": ["127.0.0.1:3000"],
            "processes": ["node"],
            "preview_supported": true
        });
        payload.as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<SandboxService>(payload).is_err(),
            "missing service.{key} must be rejected"
        );
    }

    for key in ["url", "provider", "port", "expires_in_secs"] {
        let mut payload = serde_json::json!({
            "url": "https://preview.example.com/sb/6080?token=**redacted**",
            "provider": "daytona",
            "port": 6080,
            "expires_in_secs": 3600
        });
        payload.as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<VncPreview>(payload).is_err(),
            "missing vnc.{key} must be rejected"
        );
    }

    for key in ["name", "is_dir"] {
        let mut payload = serde_json::json!({"name": "src", "is_dir": true, "size": 12});
        payload.as_object_mut().unwrap().remove(key);
        assert!(
            serde_json::from_value::<SandboxFileEntry>(payload).is_err(),
            "missing file entry.{key} must be rejected"
        );
    }
}

#[test]
fn sandbox_payloads_accept_valid_and_nullable_fields() {
    let details: SandboxDetails =
        serde_json::from_value(valid_sandbox_details_json()).expect("valid sandbox details");
    assert_eq!(details.sandbox.provider, "docker");
    assert_eq!(details.sandbox.runtime.id, "runtime-1");
    assert_eq!(details.sandbox.runtime.repo_cloned, Some(true));
    assert_eq!(details.status.id, "sandbox-1");
    assert_eq!(details.status.state, "running");

    let mut nullable = valid_sandbox_details_json();
    nullable["sandbox"]["runtime"]["repo_cloned"] = serde_json::Value::Null;
    nullable["sandbox"]["runtime"]["clone_origin_url"] = serde_json::Value::Null;
    nullable["sandbox"]["runtime"]["clone_branch"] = serde_json::Value::Null;
    let details: SandboxDetails =
        serde_json::from_value(nullable).expect("nullable required fields stay valid");
    assert_eq!(details.sandbox.runtime.repo_cloned, None);
    assert_eq!(details.sandbox.runtime.clone_origin_url, None);
    assert_eq!(details.sandbox.runtime.clone_branch, None);

    let service: SandboxService = serde_json::from_value(serde_json::json!({
        "port": 3000,
        "addresses": [],
        "processes": [],
        "preview_supported": false
    }))
    .expect("empty collections are valid");
    assert_eq!(service.port, 3000);
    assert!(service.addresses.is_empty());

    let entry: SandboxFileEntry =
        serde_json::from_value(serde_json::json!({"name": "src", "is_dir": true}))
            .expect("optional size and path may be absent");
    assert_eq!(entry.name, "src");
    assert!(entry.is_dir);
    assert_eq!(entry.size, None);

    let mut absent_optional = valid_sandbox_details_json();
    let runtime = absent_optional["sandbox"]["runtime"]
        .as_object_mut()
        .unwrap();
    runtime.remove("repo_cloned");
    runtime.remove("clone_origin_url");
    runtime.remove("clone_branch");
    let details: SandboxDetails =
        serde_json::from_value(absent_optional).expect("absent Option fields deserialize as None");
    assert_eq!(details.sandbox.runtime.repo_cloned, None);
    assert_eq!(details.sandbox.runtime.clone_origin_url, None);
    assert_eq!(details.sandbox.runtime.clone_branch, None);

    let resources: SandboxResources =
        serde_json::from_value(serde_json::json!({})).expect("every resource field is optional");
    assert_eq!(resources.cpu_cores, None);
}
