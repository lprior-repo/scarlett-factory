#![allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
//! Target resolution against in-memory ports. These are not captured from the shipped
//! `rules.js`; they pin the branches that the JavaScript takes for linked, unlinked and
//! mismatched-host deliveries.

use std::pin::pin;
use std::task::{Context, Poll, Waker};

use factory_integration_core::Failure;
use mastra_contracts::gitlab_reference::encode_source_id;
use mastra_contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Value, json};

use super::{ConfiguredKey, Ingest, RepositoryTarget, RulePorts, Status, ingest};
use crate::routed_sources::{Binding, GitLabSelection};

const HOST: &str = "gitlab.example.com";
const INSTALLATION: &str = "inst-1";
const ORG: &str = "org-1";
const FACTORY_PROJECT: &str = "fp-1";
const PROJECT_ID: u64 = 42;

/// The fake ports never suspend, so the first poll resolves the future.
fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::noop();
    let mut context = Context::from_waker(waker);
    let mut future = pin!(future);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
    }
}

#[derive(Default)]
struct FakePorts {
    keys: Vec<ConfiguredKey>,
    targets: Vec<RepositoryTarget>,
    installation_host: Option<String>,
    project_exists: bool,
    selection: Option<GitLabSelection>,
    bindings: Vec<Binding>,
    active_connection: Option<String>,
}

impl RulePorts for FakePorts {
    async fn configured_external_keys(&self) -> Result<Vec<ConfiguredKey>, Failure> {
        Ok(self
            .keys
            .iter()
            .map(|key| ConfiguredKey {
                installation_external_id: key.installation_external_id.clone(),
                repository_external_id: key.repository_external_id.clone(),
            })
            .collect())
    }

    async fn repository_targets(
        &self,
        _installation_external_id: &str,
        _repository_external_id: &str,
    ) -> Result<Vec<RepositoryTarget>, Failure> {
        Ok(self
            .targets
            .iter()
            .map(|target| RepositoryTarget {
                org_id: target.org_id.clone(),
                factory_project_id: target.factory_project_id.clone(),
            })
            .collect())
    }

    async fn installation_host(
        &self,
        _org_id: &str,
        _installation_external_id: &str,
    ) -> Result<Option<String>, Failure> {
        Ok(self.installation_host.clone())
    }

    async fn factory_project_exists(
        &self,
        _org_id: &str,
        _factory_project_id: &str,
    ) -> Result<bool, Failure> {
        Ok(self.project_exists)
    }

    async fn gitlab_selection(&self, _org_id: &str) -> Result<GitLabSelection, Failure> {
        Ok(match &self.selection {
            Some(selection) => GitLabSelection {
                enabled: selection.enabled,
                source_ids: selection.source_ids.clone(),
            },
            None => GitLabSelection {
                enabled: false,
                source_ids: Vec::new(),
            },
        })
    }

    async fn gitlab_bindings(&self, _org_id: &str) -> Result<Vec<Binding>, Failure> {
        Ok(self
            .bindings
            .iter()
            .map(|binding| Binding {
                factory_project_id: binding.factory_project_id.clone(),
                source_id: binding.source_id.clone(),
            })
            .collect())
    }

    async fn resolve_active_connection(
        &self,
        _connection_id: &str,
        _host: &str,
    ) -> Result<Option<String>, Failure> {
        Ok(self.active_connection.clone())
    }
}

fn issue_open(web_url: &str, instance_host: Option<&str>) -> ParsedGitLabWebhook {
    ParsedGitLabWebhook {
        event: "Issue Hook".to_owned(),
        delivery_id: "delivery-1".to_owned(),
        instance_host: instance_host.map(str::to_owned),
        payload: json!({
            "object_kind": "issue",
            "user_username": "alice",
            "project": {
                "id": PROJECT_ID,
                "path_with_namespace": "group/project",
                "web_url": web_url,
            },
            "object_attributes": { "action": "open", "iid": 7 },
        }),
    }
}

fn project_source_id() -> String {
    encode_source_id(&json!({
        "host": HOST,
        "projectId": PROJECT_ID.to_string(),
    }))
    .expect("source id encodes")
}

fn linked_ports() -> FakePorts {
    let source_id = project_source_id();
    FakePorts {
        keys: vec![ConfiguredKey {
            installation_external_id: INSTALLATION.to_owned(),
            repository_external_id: PROJECT_ID.to_string(),
        }],
        targets: vec![RepositoryTarget {
            org_id: ORG.to_owned(),
            factory_project_id: FACTORY_PROJECT.to_owned(),
        }],
        installation_host: Some(HOST.to_owned()),
        project_exists: true,
        selection: Some(GitLabSelection {
            enabled: true,
            source_ids: vec![source_id.clone()],
        }),
        bindings: vec![Binding {
            factory_project_id: FACTORY_PROJECT.to_owned(),
            source_id,
        }],
        active_connection: None,
    }
}

fn project_url() -> String {
    format!("https://{HOST}/group/project")
}

#[test]
fn linked_delivery_routes_to_the_bound_project() {
    let ports = linked_ports();
    let parsed = issue_open(&project_url(), Some(HOST));

    let outcome = block_on(ingest(&ports, &parsed)).expect("ingest succeeds");

    let routed = match outcome {
        Ingest::Routed(routed) => routed,
        other => panic!("expected a routed delivery, got {other:?}"),
    };
    assert_eq!(routed.routes.len(), 1);
    let route = &routed.routes[0];
    assert_eq!(route.factory_project_id, FACTORY_PROJECT);
    assert_eq!(route.source_id, project_source_id());
    assert_eq!(route.connection_ids, vec![INSTALLATION.to_owned()]);
    assert!(route.issue_source_key.is_some());
    // `rules.js` reads both iids from `object_attributes` for non-Note hooks, so an issue's iid
    // also yields a merge-request key.
    assert!(route.merge_request_key.is_some());
}

#[test]
fn active_connection_replaces_the_installation_id() {
    let ports = FakePorts {
        active_connection: Some("conn-active".to_owned()),
        ..linked_ports()
    };
    let parsed = issue_open(&project_url(), Some(HOST));

    let Ingest::Routed(routed) = block_on(ingest(&ports, &parsed)).expect("ingest succeeds") else {
        panic!("expected a routed delivery");
    };
    assert_eq!(
        routed.routes[0].connection_ids,
        vec!["conn-active".to_owned()]
    );
}

#[test]
fn unlinked_repository_is_ignored() {
    let ports = FakePorts {
        targets: Vec::new(),
        ..linked_ports()
    };
    let parsed = issue_open(&project_url(), Some(HOST));

    assert_eq!(
        block_on(ingest(&ports, &parsed)).expect("ingest succeeds"),
        Ingest::Done(Status::Ignored)
    );
}

#[test]
fn declared_host_disagreeing_with_project_url_is_ignored() {
    let ports = linked_ports();
    let parsed = issue_open(&project_url(), Some("other.example.com"));

    assert_eq!(
        block_on(ingest(&ports, &parsed)).expect("ingest succeeds"),
        Ingest::Done(Status::Ignored)
    );
}

#[test]
fn installation_on_another_host_is_not_a_target() {
    let ports = FakePorts {
        installation_host: Some("other.example.com".to_owned()),
        ..linked_ports()
    };
    let parsed = issue_open(&project_url(), Some(HOST));

    assert_eq!(
        block_on(ingest(&ports, &parsed)).expect("ingest succeeds"),
        Ingest::Done(Status::Ignored)
    );
}

#[test]
fn deleted_factory_project_is_missing() {
    let ports = FakePorts {
        project_exists: false,
        ..linked_ports()
    };
    let parsed = issue_open(&project_url(), Some(HOST));

    assert_eq!(
        block_on(ingest(&ports, &parsed)).expect("ingest succeeds"),
        Ingest::Done(Status::Missing)
    );
}

#[test]
fn zero_project_id_is_ignored() {
    let ports = linked_ports();
    let mut parsed = issue_open(&project_url(), Some(HOST));
    parsed.payload["project"]["id"] = Value::from(0);

    assert_eq!(
        block_on(ingest(&ports, &parsed)).expect("ingest succeeds"),
        Ingest::Done(Status::Ignored)
    );
}
