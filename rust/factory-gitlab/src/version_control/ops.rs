//! The version-control operations, ported from `version-control.js`. Each keeps the JS order of
//! context resolution, storage reads, and validation, so the recorded side effects match.

use serde_json::{Map, Value, json};

use super::inputs::{
    GetPullRequestInput, ListPullRequestsInput, RegisterInstallationInput,
    RegisterRepositoriesInput, RepositoryInput, RepositoryRef,
};
use super::mapping::{is_draft, to_pull_request, truthy};
use super::validate::{
    assert_same_instance, normalize_host, normalize_slug, page_cursor, parse_connection,
    require_positive_id, web_base_url,
};
use super::{
    InstallationUpsert, RepositoryUpsert, StoredInstallation, StoredRepository, VcContext, VcError,
    VersionControlContexts, VersionControlStore,
};
use crate::api::{GitLabClientError, MergeRequestListState};

/// GitLab's merge-request page size; a full page means another page may exist.
const MERGE_REQUEST_PAGE_SIZE: usize = 30;

/// Port of the JS state mapping. `closed` lists everything and keeps closed or merged requests.
fn list_state(state: Option<&str>) -> Result<(MergeRequestListState, bool), VcError> {
    match state.unwrap_or("opened") {
        "open" | "opened" => Ok((MergeRequestListState::Opened, false)),
        "closed" => Ok((MergeRequestListState::All, true)),
        "merged" => Ok((MergeRequestListState::Merged, false)),
        "all" => Ok((MergeRequestListState::All, false)),
        _ => Err(VcError::with_status(
            400,
            "GitLab pull request state is invalid.",
        )),
    }
}

fn merge_request_array(value: Option<Value>) -> Result<Vec<Value>, VcError> {
    match value {
        Some(Value::Array(items)) => Ok(items),
        _ => Err(VcError::plain(
            "GitLab merge requests response is not an array.",
        )),
    }
}

/// Port of the installation metadata spread: the stored metadata, then `connection` and `host`.
fn installation_metadata(
    metadata: Option<&Map<String, Value>>,
    connection: Value,
    host: String,
) -> Value {
    let mut merged = metadata.cloned().unwrap_or_default();
    merged.insert("connection".into(), connection);
    merged.insert("host".into(), Value::String(host));
    Value::Object(merged)
}

fn repository_upsert(
    installation_id: &str,
    repository: &RepositoryInput,
) -> Result<RepositoryUpsert, VcError> {
    Ok(RepositoryUpsert {
        installation_id: installation_id.to_string(),
        external_id: repository.external_id.clone(),
        slug: normalize_slug(&repository.slug)?,
        default_branch: repository.default_branch.clone(),
        provider_metadata: repository.metadata.clone(),
    })
}

/// Version-control operations over injected context resolution and storage.
pub struct VersionControl<'a> {
    contexts: &'a dyn VersionControlContexts,
    store: &'a dyn VersionControlStore,
}

impl<'a> VersionControl<'a> {
    pub fn new(
        contexts: &'a dyn VersionControlContexts,
        store: &'a dyn VersionControlStore,
    ) -> Self {
        Self { contexts, store }
    }

    /// Port of `listPullRequests`.
    pub fn list_pull_requests(&self, input: &ListPullRequestsInput) -> Result<Value, VcError> {
        let context = self.contexts.context_for(&input.connection, None)?;
        let page = page_cursor(input.cursor.as_ref())?;
        let (state, closed_only) = list_state(input.state.as_deref())?;
        let listed = merge_request_array(context.api.list_merge_requests(
            &input.source_id,
            Some(page),
            Some(state),
        )?)?;
        let next_cursor = (listed.len() == MERGE_REQUEST_PAGE_SIZE).then(|| (page + 1).to_string());
        let drop_drafts = input.include_drafts == Some(Value::Bool(false));
        let pull_requests: Vec<Value> = listed
            .iter()
            .filter(|merge_request| {
                !closed_only
                    || matches!(
                        merge_request.get("state").and_then(Value::as_str),
                        Some("closed" | "merged")
                    )
            })
            .filter(|merge_request| !drop_drafts || !truthy(&is_draft(merge_request)))
            .map(to_pull_request)
            .collect();
        Ok(json!({ "pullRequests": pull_requests, "nextCursor": next_cursor }))
    }

    /// Port of `getPullRequest`: a GitLab 404 is a missing pull request, reported as null.
    pub fn get_pull_request(&self, input: &GetPullRequestInput) -> Result<Value, VcError> {
        let context = self.contexts.context_for(&input.connection, None)?;
        let iid = require_positive_id(&input.pull_request_id, "merge request")?;
        match context.api.get_merge_request(&input.source_id, iid) {
            Ok(Some(merge_request)) => Ok(to_pull_request(&merge_request)),
            Ok(None) => Err(VcError::plain("GitLab merge request response is empty.")),
            Err(GitLabClientError::Api(api)) if api.status == Some(404) => Ok(Value::Null),
            Err(error) => Err(error.into()),
        }
    }

    /// Port of `registerInstallation`.
    pub fn register_installation(
        &self,
        input: &RegisterInstallationInput,
    ) -> Result<Value, VcError> {
        let installation = &input.installation;
        let metadata = installation.metadata.as_ref().and_then(Value::as_object);
        let connection = parse_connection(metadata.and_then(|map| map.get("connection")))
            .ok_or_else(|| {
                VcError::with_status(
                    400,
                    "GitLab installation metadata must include a valid connection.",
                )
            })?;
        let context = self.contexts.context_for(&connection, None)?;
        let linked = self
            .store
            .find_installation_by_external_id(&input.org_id, &installation.external_id)?;
        let linked_host = linked
            .as_ref()
            .and_then(|found| found.provider_metadata.get("host"))
            .and_then(Value::as_str);
        assert_same_instance(linked_host, &context.host)?;
        let provider_metadata = installation_metadata(
            metadata,
            context.connection.clone(),
            normalize_host(&context.host)?,
        );
        self.store.upsert_installation(&InstallationUpsert {
            org_id: input.org_id.clone(),
            connected_by_user_id: input.user_id.clone(),
            external_id: installation.external_id.clone(),
            account_name: installation.account_name.clone(),
            account_type: installation.account_type.clone(),
            provider_metadata,
        })
    }

    /// Port of `registerRepositories`: every slug is normalized before any write. The upserts
    /// all start (as `Promise.all` does), and the first failure is the one reported.
    pub fn register_repositories(
        &self,
        input: &RegisterRepositoriesInput,
    ) -> Result<Value, VcError> {
        let upserts = input
            .repositories
            .iter()
            .map(|repository| repository_upsert(&input.installation_id, repository))
            .collect::<Result<Vec<_>, VcError>>()?;
        let results: Vec<Result<Value, VcError>> = upserts
            .iter()
            .map(|upsert| self.store.upsert_repository(&input.org_id, upsert))
            .collect();
        let values = results
            .into_iter()
            .collect::<Result<Vec<Value>, VcError>>()?;
        Ok(Value::Array(values))
    }

    /// Port of `getRepositoryTarget`.
    pub fn get_repository_target(&self, input: &RepositoryRef) -> Result<Value, VcError> {
        let (repository, installation) = self.load(input)?;
        let context = self.stored_context(&installation)?;
        Ok(json!({
            "connection": context.connection,
            "sourceId": format!("{}:{}", repository.external_id, repository.slug),
        }))
    }

    /// Port of `getRepositoryAccess`. The token is minted before the web base URL is checked.
    pub fn get_repository_access(&self, input: &RepositoryRef) -> Result<Value, VcError> {
        let (repository, installation) = self.load(input)?;
        let context = self.stored_context(&installation)?;
        let mint = context.repository_access_token.as_ref().ok_or_else(|| {
            VcError::with_status(
                501,
                "This GitLab connection does not expose credentials for repository cloning.",
            )
        })?;
        let token = mint()?;
        let base = web_base_url(&context.host, context.web_base_url.as_deref())?;
        let slug = normalize_slug(&repository.slug)?;
        Ok(json!({
            "cloneUrl": format!("{base}/{slug}.git"),
            "authorization": { "scheme": "bearer", "token": token, "username": "oauth2" },
        }))
    }

    fn load(
        &self,
        input: &RepositoryRef,
    ) -> Result<(StoredRepository, StoredInstallation), VcError> {
        let repository = self
            .store
            .get_repository(&input.org_id, &input.repository_id)?
            .ok_or_else(|| VcError::plain("Version-control repository not found."))?;
        let installation = self
            .store
            .get_installation(&input.org_id, &repository.installation_id)?
            .ok_or_else(|| VcError::plain("Version-control installation not found."))?;
        Ok((repository, installation))
    }

    fn stored_context(&self, installation: &StoredInstallation) -> Result<VcContext<'_>, VcError> {
        let connection = parse_connection(installation.provider_metadata.get("connection"))
            .ok_or_else(|| {
                VcError::with_status(500, "GitLab installation connection metadata is invalid.")
            })?;
        let stored_host = installation
            .provider_metadata
            .get("host")
            .and_then(Value::as_str);
        let context = self.contexts.context_for(&connection, stored_host)?;
        assert_same_instance(stored_host, &context.host)?;
        Ok(context)
    }
}
