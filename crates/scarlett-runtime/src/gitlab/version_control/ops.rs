use serde_json::{Value, json};

use super::inputs::{
    ListPullRequestsInput, RepositoryRef,
};
use super::mapping::{is_draft, to_pull_request, truthy};
use super::validate::{
    assert_same_instance, normalize_slug, page_cursor, parse_connection,
    web_base_url,
};
use super::{
    StoredInstallation, StoredRepository, VcContext, VcError,
    VersionControlContexts, VersionControlStore,
};

const MERGE_REQUEST_PAGE_SIZE: usize = 30;

fn gitlab_state(state: Option<&str>) -> &str {
    match state {
        None => "opened",
        Some("open") => "opened",
        Some("closed") => "all",
        Some(other) => other,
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

    pub fn list_pull_requests(&self, input: &ListPullRequestsInput) -> Result<Value, VcError> {
        let context = self.contexts.context_for(&input.connection, None)?;
        let page = page_cursor(input.cursor.as_ref())?;
        let closed_only = input.state.as_deref() == Some("closed");
        let listed = merge_request_array(context.api.list_merge_requests(
            &input.source_id,
            Some(page),
            Some(gitlab_state(input.state.as_deref())),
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
