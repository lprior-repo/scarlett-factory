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
        socket_closed(TerminalStatus::Connected),
        TerminalStatus::Closed
    );
    assert_eq!(socket_closed(TerminalStatus::Error), TerminalStatus::Error);
    assert_eq!(key_bytes("Enter"), Some(vec![b'\r']));
    assert_eq!(key_bytes("ArrowUp"), Some(b"\x1b[A".to_vec()));
    assert_eq!(key_bytes("F1"), None);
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
    assert_eq!(rows[0].path, "/docs");
    assert_eq!(
        move_tree_cursor(&rows, 0, "ArrowRight", &mut expanded),
        Some(0)
    );
    assert!(expanded.contains("/docs"));
    rows = visible_rows(&root, &expanded, &Default::default());
    assert!(rows[0].expanded);
    assert_eq!(
        move_tree_cursor(&rows, 0, "ArrowLeft", &mut expanded),
        Some(0)
    );
    assert!(!expanded.contains("/docs"));
}

#[test]
fn sandbox_preview_limits_and_network_states_are_consumable() {
    assert!(matches!(
        declared_preview(Some(256 * 1024 + 1)),
        Some(sandbox::FilePreview::TooLarge(_))
    ));
    assert_eq!(classify_preview(b""), sandbox::FilePreview::Empty);
    assert_eq!(classify_preview(b"a\0b"), sandbox::FilePreview::Binary);
    assert_eq!(
        classify_preview(b"hello"),
        sandbox::FilePreview::Text("hello".to_owned())
    );
    assert_eq!(
        network_description(Some(&NetworkPolicy::Cidr {
            cidr_allow_list: sandbox::CidrAllowList {
                cidrs: vec!["10.0.0.0/8".to_owned()]
            }
        })),
        (
            "CIDR allow list".to_owned(),
            Some(("Allowed CIDRs".to_owned(), "10.0.0.0/8".to_owned()))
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

#[derive(Default)]
struct FakeTransport {
    calls: std::sync::Mutex<Vec<(String, Option<String>)>>,
    sockets: std::sync::Mutex<Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    selected_project: std::sync::Mutex<Option<Signal<Option<String>>>>,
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
        Box::pin(async { Err(ClientError::transport("unavailable")) })
    }

    fn preview<'a>(
        &'a self,
        _run_id: &'a str,
        _port: u16,
    ) -> api::BoxFuture<'a, Result<String, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable")) })
    }

    fn vnc<'a>(&'a self, _run_id: &'a str) -> api::BoxFuture<'a, Result<VncPreview, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable")) })
    }

    fn access_command<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> api::BoxFuture<'a, Result<String, ClientError>> {
        Box::pin(async { Err(ClientError::transport("unavailable")) })
    }
}

struct UnavailableWorkspace;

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
        Box::pin(async { Err(ClientError::transport("unavailable")) })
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
}

#[component]
fn TerminalFixture(transport: Arc<FakeTransport>, initial_project: Option<String>) -> Element {
    let selected_project = use_signal(|| initial_project.clone());
    *transport.selected_project.lock().unwrap() = Some(selected_project);
    TerminalScreen(terminal::TerminalScreenProps {
        registration: registration(
            Arc::new(UnavailableSandbox),
            Arc::new(UnavailableWorkspace),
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
    settle(&mut dom);
    assert!(transport.calls.lock().unwrap().is_empty());
    let text = texts(dom.render_immediate_to_vec());
    assert!(
        text.iter()
            .any(|text| text.contains("Choose a project before opening the terminal."))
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
    let selected_project = transport
        .selected_project
        .lock()
        .unwrap()
        .expect("fixture signal");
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
