use std::collections::HashSet;

use crate::integration_core::Failure;
use scarlett_core::contracts::gitlab_reference::encode_source_id;
use scarlett_core::contracts::gitlab_webhook_request::ParsedGitLabWebhook;
use serde_json::{Number, json};

use super::keys::route_source_keys;
use super::{RepositoryTarget, RulePorts};

pub(super) struct Candidate {
    pub target: RepositoryTarget,
    pub connection_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    pub org_id: String,
    pub factory_project_id: String,
    pub source_id: String,
    pub connection_ids: Vec<String>,
    pub issue_source_key: Option<String>,
    pub merge_request_key: Option<String>,
}

#[derive(Debug, PartialEq)]
pub(super) enum Decision {
    Missing,
    Ignored,
    Eligible(Route),
}

pub(super) async fn targets<P: RulePorts>(
    ports: &P,
    repository_id: &str,
    host: &str,
) -> Result<Vec<Candidate>, Failure> {
    let mut grouped: Vec<Candidate> = Vec::new();
    let keys = ports.configured_external_keys().await?;
    for key in keys
        .iter()
        .filter(|key| key.repository_external_id == repository_id)
    {
        let targets = ports
            .repository_targets(&key.installation_external_id, repository_id)
            .await?;
        for target in targets {
            let installation_host = ports
                .installation_host(&target.org_id, &key.installation_external_id)
                .await?;
            if installation_host.as_deref().map(super::normalize_host)
                != Some(super::normalize_host(host))
            {
                continue;
            }
            match grouped.iter_mut().find(|candidate| {
                candidate.target.org_id == target.org_id
                    && candidate.target.factory_project_id == target.factory_project_id
            }) {
                Some(current) => {
                    if !current
                        .connection_ids
                        .contains(&key.installation_external_id)
                    {
                        current
                            .connection_ids
                            .push(key.installation_external_id.clone());
                    }
                }
                None => grouped.push(Candidate {
                    connection_ids: vec![key.installation_external_id.clone()],
                    target,
                }),
            }
        }
    }
    Ok(grouped)
}

pub(super) async fn decide_target<P: RulePorts>(
    ports: &P,
    parsed: &ParsedGitLabWebhook,
    candidate: &Candidate,
    host: &str,
    project_id: &Number,
) -> Result<Decision, Failure> {
    let org_id = candidate.target.org_id.as_str();
    let factory_project_id = candidate.target.factory_project_id.as_str();

    if !ports
        .factory_project_exists(org_id, factory_project_id)
        .await?
    {
        return Ok(Decision::Missing);
    }

    let source_id = encode_source_id(&json!({
        "host": host,
        "projectId": project_id.to_string(),
    }))
    .map_err(|error| Failure(format!("GitLab source id: {error:?}")))?;

    let selection = ports.gitlab_selection(org_id).await?;
    if !selection.enabled || !selection.source_ids.contains(&source_id) {
        return Ok(Decision::Ignored);
    }

    let bindings = ports.gitlab_bindings(org_id).await?;
    let bound = bindings.iter().any(|binding| {
        binding.source_id == source_id && binding.factory_project_id == factory_project_id
    });
    if !bound {
        return Ok(Decision::Ignored);
    }

    let mut connection_ids: Vec<String> = Vec::with_capacity(candidate.connection_ids.len());
    let mut seen = HashSet::new();
    for connection_id in &candidate.connection_ids {
        let resolved = match ports.resolve_active_connection(connection_id, host).await? {
            Some(resolved) => resolved,
            None => connection_id.clone(),
        };
        if seen.insert(resolved.clone()) {
            connection_ids.push(resolved);
        }
    }

    let (issue_source_key, merge_request_key) = route_source_keys(host, project_id, parsed)?;
    Ok(Decision::Eligible(Route {
        org_id: org_id.to_owned(),
        factory_project_id: factory_project_id.to_owned(),
        source_id,
        connection_ids,
        issue_source_key,
        merge_request_key,
    }))
}
