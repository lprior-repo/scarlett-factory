use jiff::Timestamp;

use crate::run_api::github::{CreatePullRequest, GithubClient, GithubError};
use crate::run_api::pull_requests::{
    github_repository_coordinates, pull_request_title, validate_creation_inputs,
};
use crate::run_api::store::{
    CreationOutcome, PullRequestCreation, PullRequestCreationStatus, PullRequestLink,
    PullRequestStore, RunFacade, RunScope, StoreError,
};

pub async fn perform_creation<R, G>(
    store: &PullRequestStore,
    github: &G,
    runs: &R,
    scope: &RunScope,
    creation_id: &str,
) -> Result<(), StoreError>
where
    R: RunFacade,
    G: GithubClient,
{
    let Some(creation) = store.creation(scope).await? else {
        return Ok(());
    };
    if creation.id != creation_id || creation.status != PullRequestCreationStatus::Pending {
        return Ok(());
    }
    if let Err(error) = attempt_creation(store, github, runs, scope, &creation).await {
        let message = error.to_string();
        store
            .complete_creation(
                scope,
                creation_id,
                CreationOutcome::Failed(message.clone()),
                Timestamp::now(),
            )
            .await?;
        return Err(StoreError::InvalidData(message));
    }
    Ok(())
}

async fn attempt_creation<R, G>(
    store: &PullRequestStore,
    github: &G,
    runs: &R,
    scope: &RunScope,
    creation: &PullRequestCreation,
) -> Result<(), StoreError>
where
    R: RunFacade,
    G: GithubClient,
{
    let inputs = runs
        .pull_request_inputs(scope, creation.force)
        .await
        .map_err(|error| StoreError::InvalidData(format!("{error:?}")))?;
    validate_creation_inputs(&inputs, creation.force)
        .map_err(|error| StoreError::InvalidData(format!("{error:?}")))?;
    let (owner, repo) = github_repository_coordinates(&inputs.normalized_origin)
        .ok_or_else(|| StoreError::InvalidData("invalid GitHub origin".to_owned()))?;
    let existing = github
        .find_open_pull_request(&owner, &repo, &inputs.run_branch)
        .await
        .map_err(github_error)?;
    let created = match existing {
        Some(existing) => existing,
        None => {
            let title = pull_request_title(&inputs);
            let body = runs.description(&inputs, &creation.model).await?;
            match github
                .create_pull_request(
                    &owner,
                    &repo,
                    CreatePullRequest {
                        title: &title,
                        head: &inputs.run_branch,
                        base: &inputs.base_branch,
                        body: &body,
                    },
                )
                .await
            {
                Ok(created) => created,
                Err(error) => match github
                    .find_open_pull_request(&owner, &repo, &inputs.run_branch)
                    .await
                    .map_err(github_error)?
                {
                    Some(existing) => existing,
                    None => return Err(github_error(error)),
                },
            }
        }
    };
    let link = PullRequestLink {
        owner,
        repo,
        number: created.number,
    };
    store
        .complete_creation(
            scope,
            &creation.id,
            CreationOutcome::Succeeded(link),
            Timestamp::now(),
        )
        .await?;
    Ok(())
}

fn github_error(error: GithubError) -> StoreError {
    StoreError::InvalidData(error.to_string())
}

#[cfg(test)]
#[path = "create-tests.rs"]
mod tests;
