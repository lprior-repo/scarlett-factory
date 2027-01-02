    use std::rc::Rc;
    use std::sync::Mutex;

    use dioxus::history::{History, MemoryHistory};
    use dioxus::prelude::*;

    use super::workspaces::api::{SandboxApi, WorkspaceApi};
    use super::workspaces::sandbox::{SandboxDetails, SandboxMode};
    use super::workspaces::terminal::{TerminalApi, TerminalEvents, TerminalSocketBox};
    use super::workspaces::{ClientError, Registration, Workspace, WorkspaceInfo, registration, routes};
    use super::*;
    use crate::playground::routed_tests::{change, settle};
    use crate::workflow_runs::WorkflowSegment;

    #[derive(Default)]
    struct FakeSandbox {
        details_calls: Mutex<Vec<String>>,
    }

    impl SandboxApi for FakeSandbox {
        fn details<'a>(
            &'a self,
            run_id: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Option<SandboxDetails>, ClientError>> {
            self.details_calls.lock().unwrap().push(run_id.to_owned());
            Box::pin(async { Ok(None) })
        }

        fn services<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Vec<workspaces::SandboxService>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn files<'a>(
            &'a self,
            _run_id: &'a str,
            _path: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Vec<workspaces::SandboxFileEntry>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn file<'a>(
            &'a self,
            _run_id: &'a str,
            _path: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Vec<u8>, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn preview<'a>(
            &'a self,
            _run_id: &'a str,
            _port: u16,
        ) -> workspaces::api::BoxFuture<'a, Result<String, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn vnc<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::VncPreview, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn access_command<'a>(
            &'a self,
            _run_id: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<String, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }
    }

    #[derive(Default)]
    struct FakeWorkspace;

    impl WorkspaceApi for FakeWorkspace {
        fn list<'a>(&'a self) -> workspaces::api::BoxFuture<'a, Result<Vec<Workspace>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn info<'a>(
            &'a self,
            _id: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<WorkspaceInfo, ClientError>> {
            Box::pin(async { Ok(WorkspaceInfo::default()) })
        }

        fn directory<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Vec<workspaces::WorkspaceItem>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn read<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
            _encoding: Option<&'a str>,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::WorkspaceFile, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn mkdir<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }

        fn delete<'a>(
            &'a self,
            _id: &'a str,
            _path: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<(), ClientError>> {
            Box::pin(async { Ok(()) })
        }

        fn search<'a>(
            &'a self,
            _id: &'a str,
            _query: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Vec<workspaces::WorkspaceSearchResult>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn search_skills<'a>(
            &'a self,
            _id: &'a str,
            _query: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<Vec<workspaces::SkillSearchResult>, ClientError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn skills<'a>(
            &'a self,
            _id: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::skills::WorkspaceSkills, ClientError>> {
            Box::pin(async { Ok(workspaces::skills::WorkspaceSkills::default()) })
        }

        fn skills_sh_search<'a>(
            &'a self,
            _id: &'a str,
            _query: &'a str,
            _limit: u32,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::skills::RegistrySkills, ClientError>> {
            Box::pin(async { Ok(workspaces::skills::RegistrySkills::default()) })
        }

        fn skills_sh_popular<'a>(
            &'a self,
            _id: &'a str,
            _limit: u32,
            _offset: u32,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::skills::RegistrySkills, ClientError>> {
            Box::pin(async { Ok(workspaces::skills::RegistrySkills::default()) })
        }

        fn skills_sh_preview<'a>(
            &'a self,
            _id: &'a str,
            _owner: &'a str,
            _repo: &'a str,
            _path: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<String, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn skills_sh_install<'a>(
            &'a self,
            _id: &'a str,
            _owner: &'a str,
            _repo: &'a str,
            _skill_name: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::skills::SkillInstallResult, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }

        fn skills_sh_update<'a>(
            &'a self,
            _id: &'a str,
            _skill_name: Option<&'a str>,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::skills::SkillUpdates, ClientError>> {
            Box::pin(async { Ok(workspaces::skills::SkillUpdates::default()) })
        }

        fn skills_sh_remove<'a>(
            &'a self,
            _id: &'a str,
            _skill_name: &'a str,
        ) -> workspaces::api::BoxFuture<'a, Result<workspaces::skills::SkillInstallResult, ClientError>> {
            Box::pin(async { Err(ClientError::transport("unavailable".to_owned())) })
        }
    }

    #[derive(Default)]
    struct FakeTerminal {
        calls: Mutex<Vec<(String, Option<String>)>>,
    }

    impl TerminalApi for FakeTerminal {
        fn connect<'a>(
            &'a self,
            run_id: &'a str,
            project_id: Option<&'a str>,
            _events: TerminalEvents,
        ) -> workspaces::terminal::BoxFuture<
            'a,
            Result<TerminalSocketBox, workspaces::terminal::TerminalConnectError>,
        > {
            self.calls
                .lock()
                .unwrap()
                .push((run_id.to_owned(), project_id.map(str::to_owned)));
            Box::pin(async {
                Err(workspaces::terminal::TerminalConnectError {
                    message: "unavailable".to_owned(),
                    recoverable: false,
                })
            })
        }
    }

    struct FixtureApis {
        sandbox: Arc<FakeSandbox>,
        terminal: Arc<FakeTerminal>,
    }

    fn fixture_screens(apis: &FixtureApis) -> RunScreens {
        let sandbox = apis.sandbox.clone();
        let terminal = apis.terminal.clone();
        RunScreens {
            registration: Arc::new(move |project_id| {
                registration(
                    sandbox.clone(),
                    Arc::new(FakeWorkspace),
                    terminal.clone(),
                    Some(project_id.to_owned()),
                )
            }),
            projects: Arc::new(|| {
                Box::pin(async {
                    Ok(vec![api::Project {
                        id: "project-one".to_owned(),
                        name: "Project One".to_owned(),
                    }])
                })
            }),
        }
    }

    #[derive(Clone)]
    struct FixtureApisHolder {
        sandbox: Arc<FakeSandbox>,
        terminal: Arc<FakeTerminal>,
    }

    impl PartialEq for FixtureApisHolder {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.sandbox, &other.sandbox)
                && Arc::ptr_eq(&self.terminal, &other.terminal)
        }
    }

    #[derive(Clone, PartialEq, Routable)]
    enum RunFixtureRoute {
        #[route("/sandbox")]
        FixtureSandbox {},
        #[route("/terminal")]
        FixtureTerminal {},
    }

    #[component]
    fn FixtureSandbox() -> Element {
        rsx! { RunSandbox { workflow_id: WorkflowSegment("wf".into()), run_id: WorkflowSegment("run-one".into()), mode: None } }
    }

    #[component]
    fn FixtureTerminal() -> Element {
        rsx! { RunTerminal { workflow_id: WorkflowSegment("wf".into()), run_id: WorkflowSegment("run-one".into()), project: None } }
    }

    #[component]
    fn RunScreenFixture(apis: FixtureApisHolder, sandbox: bool) -> Element {
        let selected = use_signal(|| None::<String>);
        use_context_provider(|| SelectedProject(selected));
        let fixture = FixtureApis {
            sandbox: apis.sandbox.clone(),
            terminal: apis.terminal.clone(),
        };
        use_context_provider(|| fixture_screens(&fixture));
        let path = if sandbox { "/sandbox" } else { "/terminal" };
        rsx! {
            dioxus::router::components::HistoryProvider {
                history: move |_| Rc::new(MemoryHistory::with_initial_path(path)) as Rc<dyn History>,
                Router::<RunFixtureRoute> {}
            }
        }
    }

    fn run_screen_dom(sandbox: bool) -> (VirtualDom, FixtureApisHolder) {
        let apis = FixtureApisHolder {
            sandbox: Arc::new(FakeSandbox::default()),
            terminal: Arc::new(FakeTerminal::default()),
        };
        let dom = VirtualDom::new_with_props(
            RunScreenFixture,
            RunScreenFixtureProps { apis: apis.clone(), sandbox },
        );
        (dom, apis)
    }

    #[test]
    fn choosing_a_project_mounts_the_sandbox_screen() {
        let (mut dom, apis) = run_screen_dom(true);
        dom.rebuild_to_vec();
        settle(&mut dom);
        let text = dioxus_ssr::render(&dom);
        assert!(text.contains("Project required"), "{text}");
        assert!(text.contains("Project One"), "{text}");
        assert!(apis.sandbox.details_calls.lock().unwrap().is_empty());
        change(&dom, "select", "project-one");
        settle(&mut dom);
        let text = dioxus_ssr::render(&dom);
        assert_eq!(
            apis.sandbox.details_calls.lock().unwrap().as_slice(),
            ["run-one".to_owned()]
        );
        assert!(
            text.contains("No sandbox"),
            "sandbox screen should mount after selection: {text:?}"
        );
    }

    #[test]
    fn choosing_a_project_mounts_the_terminal_screen() {
        let (mut dom, apis) = run_screen_dom(false);
        dom.rebuild_to_vec();
        settle(&mut dom);
        let text = dioxus_ssr::render(&dom);
        assert!(text.contains("Project required"), "{text}");
        assert!(text.contains("Project One"), "{text}");
        assert!(apis.terminal.calls.lock().unwrap().is_empty());
        change(&dom, "select", "project-one");
        settle(&mut dom);
        assert_eq!(
            apis.terminal.calls.lock().unwrap().as_slice(),
            [("run-one".to_owned(), Some("project-one".to_owned()))]
        );
    }

    #[test]
    fn sandbox_mode_urls_replace_the_mode_and_drop_it_for_terminal() {
        assert_eq!(
            routes::sandbox_path("wf one", "run/1", SandboxMode::Terminal),
            "/workflows/wf%20one/runs/run%2F1/sandbox"
        );
        assert_eq!(
            routes::sandbox_path("wf", "run", SandboxMode::Services),
            "/workflows/wf/runs/run/sandbox?mode=services"
        );
        assert_eq!(
            routes::sandbox_path("wf", "run", SandboxMode::Filesystem),
            "/workflows/wf/runs/run/sandbox?mode=filesystem"
        );
        assert_eq!(
            routes::sandbox_path("wf", "run", SandboxMode::Vnc),
            "/workflows/wf/runs/run/sandbox?mode=vnc"
        );
    }

    #[test]
    fn workspace_urls_carry_the_project_and_drop_the_file_on_workspace_switches() {
        assert_eq!(
            routes::workspace_path("factory one", None, None),
            "/factories/factory%20one/workspaces"
        );
        assert_eq!(
            routes::workspace_path("factory", Some("ws one"), None),
            "/factories/factory/workspaces/ws%20one"
        );
        assert_eq!(
            routes::workspace_path("factory", Some("ws"), Some("docs/a b.md")),
            "/factories/factory/workspaces/ws?file=docs%2Fa%20b.md"
        );
        assert_eq!(
            routes::terminal_path("wf", "run"),
            "/workflows/wf/runs/run/terminal"
        );
    }
