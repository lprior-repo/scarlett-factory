//! `integrations/github/acceptance-labels.js`: `reconcileGithubAcceptanceLabels` and
//! `resolveRepository` — reflecting a maintainer's acceptance of a triaged GitHub issue back
//! onto the issue.
//!
//! The triage skill stamps `status: needs approval` on the issue and never removes it, so the
//! acceptance gesture on the board is the only point that can clear it. The reconcile runs for a
//! GitHub issue card whose work item carries a numeric `githubRepositoryId` and a
//! `githubIssueNumber` of at least one. It walks the project's source-control connections in
//! order, resolving the first repository whose JavaScript-`Number`-coerced `externalId` equals
//! the work item's repository id, and removes the label through that repository's installation.
//! The first matching repository whose installation `externalId` is not a JavaScript integer
//! ends the walk with no target. A GitHub `404` on either the resolution reads or the label write
//! is suppressed; every other failure is a warning and otherwise swallowed — the acceptance must
//! not fail on a label cleanup.
//!
//! This slice performs no real GitHub writes: the provider reads and the label write are
//! boundaries, and the replay drives them from the capture fixture.

use crate::card::Card;
use crate::config::js_to_number;
use crate::platform_error::JavaScriptOptionalNumber;
use async_trait::async_trait;

/// `NEEDS_APPROVAL_LABEL`: the triage label the acceptance gesture clears.
pub const NEEDS_APPROVAL_LABEL: &str = "status: needs approval";

/// A provider read or label write failure as the acceptance reconcile sees it: the JavaScript
/// error object reduced to the fields the reconcile reads.
#[derive(Clone, Debug, PartialEq)]
pub struct GithubAcceptanceError {
    /// `error.status`: the HTTP status when the provider set one. `Undefined` and `Null` never
    /// compare equal to the JavaScript `404`.
    pub status: JavaScriptOptionalNumber,
    /// `error.message`; the whole error object is the second `console.warn` argument.
    pub message: String,
}

impl GithubAcceptanceError {
    /// `error.status === 404`: only the JavaScript number `404` compares equal.
    fn is_not_found(&self) -> bool {
        matches!(self.status, JavaScriptOptionalNumber::Number(status) if status == 404.0)
    }
}

/// A connection row the hierarchy walk reads.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceConnection {
    /// `connection.id`.
    pub id: String,
    /// `connection.installationId`.
    pub installation_id: String,
}

/// An installation row the hierarchy walk reads.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceInstallation {
    /// `installation.externalId`, read with the JavaScript `Number` coercion.
    pub external_id: String,
}

/// A project-repository link the hierarchy walk reads.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceLink {
    /// `link.repositoryId`.
    pub repository_id: String,
}

/// A repository row the hierarchy walk reads.
#[derive(Clone, Debug, PartialEq)]
pub struct AcceptanceRepository {
    /// `repository.externalId`, read with the JavaScript `Number` coercion.
    pub external_id: String,
    /// `repository.slug`.
    pub slug: String,
}

/// The resolved provider target `resolveRepository` returns.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedAcceptanceRepository {
    /// `installationId`: the installation's `externalId` read with the JavaScript `Number`
    /// coercion and checked with `Number.isInteger`.
    pub installation_id: f64,
    /// `slug`: the repository slug.
    pub slug: String,
}

/// The source-control reads `resolveRepository` walks. Each method is one original call, in the
/// order the walk makes them; the scopes are the original's.
#[async_trait]
pub trait AcceptanceSourceControl: Send + Sync {
    /// `sourceControl.connections.list({ orgId, factoryProjectId })`.
    async fn list_connections(
        &self,
        org_id: &str,
        factory_project_id: &str,
    ) -> Result<Vec<AcceptanceConnection>, GithubAcceptanceError>;

    /// `sourceControl.installations.get({ orgId, id })`; an absent row is `Ok(None)`.
    async fn get_installation(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<AcceptanceInstallation>, GithubAcceptanceError>;

    /// `sourceControl.projectRepositories.list({ orgId, connectionId })`.
    async fn list_project_repositories(
        &self,
        org_id: &str,
        connection_id: &str,
    ) -> Result<Vec<AcceptanceLink>, GithubAcceptanceError>;

    /// `sourceControl.repositories.get({ orgId, id })`; an absent row is `Ok(None)`.
    async fn get_repository(
        &self,
        org_id: &str,
        id: &str,
    ) -> Result<Option<AcceptanceRepository>, GithubAcceptanceError>;
}

/// The GitHub label write the acceptance reconcile performs.
#[async_trait]
pub trait GithubAcceptanceLabelWriter: Send + Sync {
    /// `github.removeIssueLabel(installationId, repoFullName, issueNumber, label)`.
    async fn remove_issue_label(
        &self,
        installation_id: f64,
        repo_full_name: &str,
        issue_number: f64,
        label: &str,
    ) -> Result<(), GithubAcceptanceError>;
}

/// The Node `console` the acceptance reconcile writes its best-effort warning to.
pub trait AcceptanceLabelConsole: Send + Sync {
    /// `console.warn(message, error)`.
    fn warn(&self, message: &str, error: &GithubAcceptanceError);
}

/// `ReconcileAcceptanceLabelsInput`: the org, the factory project, and the accepted card.
pub struct AcceptanceLabelsInput<'a> {
    /// `input.orgId`.
    pub org_id: &'a str,
    /// `input.factoryProjectId`.
    pub factory_project_id: &'a str,
    /// `input.item`: the accepted card.
    pub item: &'a Card,
}

/// The JavaScript `Number.isInteger`: a finite, integral value.
fn js_is_integer(value: f64) -> bool {
    value.is_finite() && value.fract() == 0.0
}

/// `resolveRepository`: walks the project's GitHub connections in order and returns the first
/// repository whose JavaScript-`Number`-coerced `externalId` equals `external_repository_id`,
/// with that connection's installation. An absent installation skips the connection; an absent
/// repository or a non-matching `externalId` skips the link. The first matching repository whose
/// installation `externalId` is not a JavaScript integer ends the walk with `None`.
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

/// `reconcileGithubAcceptanceLabels`: clears `status: needs approval` from the accepted card's
/// issue. The early refusals (a non-GitHub or non-issue source, an absent or non-numeric
/// repository id, an issue number below one) do nothing. A GitHub `404` on the resolution reads
/// or the label write is suppressed; any other failure warns and is otherwise swallowed.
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
