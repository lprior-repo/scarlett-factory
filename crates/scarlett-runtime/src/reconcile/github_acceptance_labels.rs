use crate::reconcile::platform_error::JavaScriptOptionalNumber;
use async_trait::async_trait;
use scarlett_core::reconcile::card::Card;
use scarlett_core::reconcile::config::js_to_number;

pub const NEEDS_APPROVAL_LABEL: &str = "status: needs approval";

#[derive(Clone, Debug, PartialEq)]
pub struct GithubAcceptanceError {
    pub status: JavaScriptOptionalNumber,
    pub message: String,
}

impl GithubAcceptanceError {
    fn is_not_found(&self) -> bool {
        matches!(self.status, JavaScriptOptionalNumber::Number(status) if status == 404.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceConnection {
    pub id: String,
    pub installation_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceInstallation {
    pub external_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceLink {
    pub repository_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceRepository {
    pub external_id: String,
    pub slug: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedAcceptanceRepository {
    pub installation_id: f64,
    pub slug: String,
}

#[async_trait]
pub trait AcceptanceSourceControl: Send + Sync {
    async fn list_connections(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<AcceptanceConnection>, GithubAcceptanceError>;

    async fn get_installation(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<AcceptanceInstallation>, GithubAcceptanceError>;

    async fn list_project_repositories(
        &self,
        org_id: &str,
        connection_id: &str,
    ) -> Result<Vec<AcceptanceLink>, GithubAcceptanceError>;

    async fn get_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<AcceptanceRepository>, GithubAcceptanceError>;
}

#[async_trait]
pub trait GithubAcceptanceLabelWriter: Send + Sync {
    async fn remove_issue_label(
        &self,
        installation_id: f64,
        repo_full_name: &str,
        issue_number: f64,
        label: &str,
    ) -> Result<(), GithubAcceptanceError>;
}

pub trait AcceptanceLabelConsole: Send + Sync {
    fn warn(&self, message: &str, error: &GithubAcceptanceError);
}

pub struct AcceptanceLabelsInput<'a> {
    pub org_id: &'a str,
    pub factory_project_id: &'a str,
    pub item: &'a Card,
}

fn js_is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

pub async fn resolve_repository(
    source_control: &dyn AcceptanceSourceControl,
    org_id: &str,
    factory_project_id: &str,
    external_repository_id: f64,
) -> Result<Option<ResolvedAcceptanceRepository>, GithubAcceptanceError> {
    for connection in source_control
        .list_connections(org_id, factory_project_id)
        .await?
    {
        let Some(installation) = source_control
            .get_installation(org_id, &connection.installation_id)
            .await?
        else {
            continue;
        };
        for link in source_control
            .list_project_repositories(org_id, &connection.id)
            .await?
        {
            let Some(repository) = source_control
                .get_repository(org_id, &link.repository_id)
                .await?
            else {
                continue;
            };
            if js_to_number(&repository.external_id) != external_repository_id {
                continue;
            }
            let installation_id = js_to_number(&installation.external_id);
            if !js_is_integer(installation_id) {
                return Ok(None);
            }
            return Ok(Some(ResolvedAcceptanceRepository {
                installation_id,
                slug: repository.slug,
            }));
        }
    }
    Ok(None)
}

pub async fn reconcile_github_acceptance_labels(
    github: &dyn GithubAcceptanceLabelWriter,
    source_control: &dyn AcceptanceSourceControl,
    console: &dyn AcceptanceLabelConsole,
    input: AcceptanceLabelsInput<'_>,
) {
    if input.item.external_source_str("integrationId") != Some("github")
        || input.item.external_source_str("type") != Some("issue")
    {
        return;
    }
    let metadata = &input.item.work_item_metadata;
    let (Some(repository_id), Some(issue_number)) = (
        metadata
            .get("githubRepositoryId")
            .and_then(|value| value.as_f64()),
        metadata
            .get("githubIssueNumber")
            .and_then(|value| value.as_f64()),
    ) else {
        return;
    };
    if issue_number < 1.0 {
        return;
    }
    let outcome: Result<(), GithubAcceptanceError> = async {
        let Some(target) = resolve_repository(
            source_control,
            input.org_id,
            input.factory_project_id,
            repository_id,
        )
        .await?
        else {
            return Ok(());
        };
        github
            .remove_issue_label(
                target.installation_id,
                &target.slug,
                issue_number,
                NEEDS_APPROVAL_LABEL,
            )
            .await
    }
    .await;
    match outcome {
        Ok(()) => {}
        Err(error) if error.is_not_found() => {}
        Err(error) => {
            console.warn(
                &format!(
                    "[factory] could not clear \"{}\" for work item {}:",
                    NEEDS_APPROVAL_LABEL, input.item.id
                ),
                &error,
            );
        }
    }
}
