use std::sync::{Arc, Mutex};

use dioxus::prelude::*;

use super::api::{self, BoxFuture, SkillSearchResult, WorkspaceFile, WorkspaceSearchResult};
use super::sandbox::{SandboxDetails, SandboxFileEntry, SandboxService, VncPreview};
use super::skills::{RegistrySkills, SkillInstallResult, SkillUpdates, WorkspaceSkills};
use super::terminal::UnavailableTerminal;
use super::workspace::{WorkspaceCapabilities, WorkspaceSafety, WorkspaceScreenProps};
use super::{ClientError, Workspace, WorkspaceInfo, WorkspaceItem, registration};

fn not_used<T>() -> BoxFuture<'static, Result<T, ClientError>> {
    Box::pin(async { Err(ClientError::transport("Not used by the workspace catalog.".to_owned())) })
}

#[derive(Default)]
struct CatalogWorkspaces {
    requested: Mutex<Vec<String>>,
}

impl CatalogWorkspaces {
    fn requested_ids(&self) -> Vec<String> {
        self.requested
            .lock()
            .map(|calls| calls.clone())
            .unwrap_or_default()
    }
}

fn workspace(id: &str, name: &str) -> Workspace {
    Workspace {
        id: id.to_owned(),
        name: name.to_owned(),
        source: None,
        agent_name: None,
        safety: WorkspaceSafety::default(),
    }
}

impl api::WorkspaceApi for CatalogWorkspaces {
    fn list<'a>(&'a self) -> BoxFuture<'a, Result<Vec<Workspace>, ClientError>> {
        Box::pin(async {
            Ok(vec![
                workspace("ws-research", "Research notes"),
                workspace("ws-release", "Release files"),
            ])
        })
    }

    fn info<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<WorkspaceInfo, ClientError>> {
        if let Ok(mut calls) = self.requested.lock() {
            calls.push(id.to_owned());
        }
        Box::pin(async {
            Ok(WorkspaceInfo {
                is_workspace_configured: true,
                capabilities: WorkspaceCapabilities {
                    has_filesystem: true,
                    ..WorkspaceCapabilities::default()
                },
                ..WorkspaceInfo::default()
            })
        })
    }

    fn directory<'a>(
        &'a self,
        _id: &'a str,
        _path: &'a str,
    ) -> BoxFuture<'a, Result<Vec<WorkspaceItem>, ClientError>> {
        Box::pin(async {
            Ok(vec![
                WorkspaceItem {
                    name: "drafts".to_owned(),
                    kind: "directory".to_owned(),
                    size: None,
                    mount: None,
                },
                WorkspaceItem {
                    name: "notes.md".to_owned(),
                    kind: "file".to_owned(),
                    size: Some(12),
                    mount: None,
                },
            ])
        })
    }

    fn read<'a>(
        &'a self,
        _id: &'a str,
        _path: &'a str,
        _encoding: Option<&'a str>,
    ) -> BoxFuture<'a, Result<WorkspaceFile, ClientError>> {
        not_used()
    }

    fn mkdir<'a>(&'a self, _id: &'a str, _path: &'a str) -> BoxFuture<'a, Result<(), ClientError>> {
        not_used()
    }

    fn delete<'a>(&'a self, _id: &'a str, _path: &'a str) -> BoxFuture<'a, Result<(), ClientError>> {
        not_used()
    }

    fn search<'a>(
        &'a self,
        _id: &'a str,
        _query: &'a str,
    ) -> BoxFuture<'a, Result<Vec<WorkspaceSearchResult>, ClientError>> {
        not_used()
    }

    fn search_skills<'a>(
        &'a self,
        _id: &'a str,
        _query: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SkillSearchResult>, ClientError>> {
        not_used()
    }

    fn skills<'a>(&'a self, _id: &'a str) -> BoxFuture<'a, Result<WorkspaceSkills, ClientError>> {
        not_used()
    }

    fn skills_sh_search<'a>(
        &'a self,
        _id: &'a str,
        _query: &'a str,
        _limit: u32,
    ) -> BoxFuture<'a, Result<RegistrySkills, ClientError>> {
        not_used()
    }

    fn skills_sh_popular<'a>(
        &'a self,
        _id: &'a str,
        _limit: u32,
        _offset: u32,
    ) -> BoxFuture<'a, Result<RegistrySkills, ClientError>> {
        not_used()
    }

    fn skills_sh_preview<'a>(
        &'a self,
        _id: &'a str,
        _owner: &'a str,
        _repo: &'a str,
        _skill_name: &'a str,
    ) -> BoxFuture<'a, Result<String, ClientError>> {
        not_used()
    }

    fn skills_sh_install<'a>(
        &'a self,
        _id: &'a str,
        _owner: &'a str,
        _repo: &'a str,
        _skill_name: &'a str,
    ) -> BoxFuture<'a, Result<SkillInstallResult, ClientError>> {
        not_used()
    }

    fn skills_sh_update<'a>(
        &'a self,
        _id: &'a str,
        _skill_name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<SkillUpdates, ClientError>> {
        not_used()
    }

    fn skills_sh_remove<'a>(
        &'a self,
        _id: &'a str,
        _skill_name: &'a str,
    ) -> BoxFuture<'a, Result<SkillInstallResult, ClientError>> {
        not_used()
    }
}

struct CatalogSandbox;

impl api::SandboxApi for CatalogSandbox {
    fn details<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SandboxDetails>, ClientError>> {
        not_used()
    }

    fn services<'a>(
        &'a self,
        _run_id: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SandboxService>, ClientError>> {
        not_used()
    }

    fn files<'a>(
        &'a self,
        _run_id: &'a str,
        _path: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SandboxFileEntry>, ClientError>> {
        not_used()
    }

    fn file<'a>(
        &'a self,
        _run_id: &'a str,
        _path: &'a str,
    ) -> BoxFuture<'a, Result<Vec<u8>, ClientError>> {
        not_used()
    }

    fn preview<'a>(
        &'a self,
        _run_id: &'a str,
        _port: u16,
    ) -> BoxFuture<'a, Result<String, ClientError>> {
        not_used()
    }

    fn vnc<'a>(&'a self, _run_id: &'a str) -> BoxFuture<'a, Result<VncPreview, ClientError>> {
        not_used()
    }

    fn access_command<'a>(&'a self, _run_id: &'a str) -> BoxFuture<'a, Result<String, ClientError>> {
        not_used()
    }
}

fn catalog_screen((workspace_id, api): (Option<String>, Arc<CatalogWorkspaces>)) -> Element {
    super::workspace::WorkspaceScreen(WorkspaceScreenProps {
        registration: registration(
            Arc::new(CatalogSandbox),
            api,
            Arc::new(UnavailableTerminal),
            Some("catalog-project".to_owned()),
        ),
        project_id: "catalog-project".to_owned(),
        workspace_id,
        file: None,
    })
}

fn rendered(workspace_id: Option<&str>) -> (String, Arc<CatalogWorkspaces>) {
    let api = Arc::new(CatalogWorkspaces::default());
    let mut dom = VirtualDom::new_with_props(
        catalog_screen,
        (workspace_id.map(str::to_owned), api.clone()),
    );
    dom.rebuild_in_place();
    for _ in 0..12 {
        dom.process_events();
        dom.render_immediate_to_vec();
    }
    (dioxus_ssr::render(&dom), api)
}

#[test]
fn workspace_list_shows_every_workspace_and_the_first_one_files() {
    let (html, api) = rendered(None);
    for expected in ["Research notes", "Release files", "drafts", "notes.md"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert_eq!(api.requested_ids(), vec!["ws-research".to_owned()]);
}

#[test]
fn workspace_detail_opens_the_requested_workspace_and_its_files() {
    let (html, api) = rendered(Some("ws-release"));
    for expected in ["Release files", "drafts", "notes.md"] {
        assert!(html.contains(expected), "missing {expected}: {html}");
    }
    assert!(api.requested_ids().iter().any(|id| id == "ws-release"));
}
