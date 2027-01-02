use std::future::Future;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use serde_json::Value;

use super::*;
use crate::run_api::github::{
    CreatePullRequest, PullRequest, PullRequestAuthor, PullRequestTimestamps, RepositoryDetails,
};
use crate::run_api::store::{
    CreationOutcome, LinkUrlError, PullRequestCreationStatus, PullRequestLink, RunScope,
};

fn expected_error<T: std::fmt::Debug, E>(result: Result<T, E>) -> Result<E, String> {
    match result {
        Err(error) => Ok(error),
        Ok(value) => Err(format!("expected an error, got {value:?}")),
    }
}

#[derive(Clone)]
struct FakeRuns {
    scope: Result<RunScope, RunFacadeError>,
    inputs: Result<RunPullRequestInputs, CreateValidationError>,
    model: Result<String, RunFacadeError>,
    enqueued: std::sync::Arc<Mutex<Vec<(RunScope, Timestamp)>>>,
}

impl FakeRuns {
    fn ready(scope: RunScope) -> Self {
        Self {
            scope: Ok(scope),
            inputs: Ok(RunPullRequestInputs {
                goal: "goal".to_owned(),
                base_branch: "main".to_owned(),
                run_branch: "run_api/run".to_owned(),
                final_git_sha: "abc123".to_owned(),
                diff: "diff --git a/a b/a\n".to_owned(),
                conclusion: Some("succeeded".to_owned()),
                successful: true,
                normalized_origin: "https://github.com/acme/widgets.git".to_owned(),
            }),
            model: Ok("default-model".to_owned()),
            enqueued: std::sync::Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl RunFacade for FakeRuns {
    fn scope(
        &self,
        _external_run_id: &str,
    ) -> impl Future<Output = Result<RunScope, RunFacadeError>> + Send {
        let result = match &self.scope {
            Ok(scope) => Ok(scope.clone()),
            Err(RunFacadeError::NotFound) => Err(RunFacadeError::NotFound),
            Err(RunFacadeError::Unavailable(error)) => {
                Err(RunFacadeError::Unavailable(error.clone()))
            }
        };
        async move { result }
    }

    fn pull_request_inputs(
        &self,
        _scope: &RunScope,
        _force: bool,
    ) -> impl Future<Output = Result<RunPullRequestInputs, CreateValidationError>> + Send {
        let result = clone_inputs(&self.inputs);
        async move { result }
    }

    fn default_model(&self) -> impl Future<Output = Result<String, RunFacadeError>> + Send {
        let result = match &self.model {
            Ok(model) => Ok(model.clone()),
            Err(RunFacadeError::NotFound) => Err(RunFacadeError::NotFound),
            Err(RunFacadeError::Unavailable(error)) => {
                Err(RunFacadeError::Unavailable(error.clone()))
            }
        };
        async move { result }
    }

    fn enqueue_pull_request_creation(
        &self,
        scope: &RunScope,
        requested_at: Timestamp,
    ) -> impl Future<Output = Result<(), RunFacadeError>> + Send {
        let scope = scope.clone();
        async move {
            self.enqueued.lock().map_err(|error| RunFacadeError::Unavailable(error.to_string()))?.push((scope, requested_at));
            Ok(())
        }
    }
}

fn clone_inputs(
    inputs: &Result<RunPullRequestInputs, CreateValidationError>,
) -> Result<RunPullRequestInputs, CreateValidationError> {
    match inputs {
        Ok(inputs) => Ok(RunPullRequestInputs {
            goal: inputs.goal.clone(),
            base_branch: inputs.base_branch.clone(),
            run_branch: inputs.run_branch.clone(),
            final_git_sha: inputs.final_git_sha.clone(),
            diff: inputs.diff.clone(),
            conclusion: inputs.conclusion.clone(),
            successful: inputs.successful,
            normalized_origin: inputs.normalized_origin.clone(),
        }),
        Err(error) => Err(error.clone()),
    }
}

#[derive(Clone, Default)]
struct FakeGithub {
    pull_request: Option<Result<PullRequestDetails, GithubError>>,
    merge_target: Option<String>,
    paused_gate: Option<Arc<(tokio::sync::Notify, tokio::sync::Notify)>>,
    stale_after_merge: Option<Arc<Mutex<Vec<String>>>>,
    pull_request_sequence: Arc<Mutex<Vec<Result<PullRequestDetails, GithubError>>>>,
    merge: Option<Result<(), GithubError>>,
    close: Option<Result<(), GithubError>>,
    repository: Option<Result<RepositoryDetails, GithubError>>,
    open_pull_request: Option<Result<Option<PullRequest>, GithubError>>,
    created: Option<Result<PullRequest, GithubError>>,
    merge_calls: Arc<Mutex<Vec<String>>>,
    find_calls: Arc<Mutex<u32>>,
    create_calls: Arc<Mutex<u32>>,
}

impl GithubClient for FakeGithub {
    fn pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
    ) -> impl Future<Output = Result<PullRequestDetails, GithubError>> + Send {
        async move {
            let scripted = {
                let mut sequence = self.pull_request_sequence.lock().map_err(|error| GithubError::Http(error.to_string()))?;
                (!sequence.is_empty()).then(|| sequence.remove(0))
            };
            let result = scripted.unwrap_or_else(|| {
                self.pull_request.clone().unwrap_or_else(|| {
                    Err(GithubError::Http("unexpected pull request call".to_owned()))
                })
            });
            result.map(|mut details| {
                if let Some(target) = &self.merge_target {
                    details.base_branch.clone_from(target);
                }
                details
            })
        }
    }

    fn check_integration(
        &self, _owner: &str, _repo: &str, _number: u64, _candidate: &PullRequestDetails,
    ) -> impl Future<Output = Result<bool, GithubError>> + Send {
        async move {
            if let Some(gate) = &self.paused_gate {
                gate.0.notify_one();
                gate.1.notified().await;
            }
            match &self.stale_after_merge {
                Some(merged) => Ok(merged.lock().map_err(|error| GithubError::Http(error.to_string()))?.is_empty()),
                None => Ok(true),
            }
        }
    }
    fn merge_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
        _method: &str,
        _expected_head_sha: Option<&str>,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        let recorded = self.merge_calls.lock().map_err(|error| GithubError::Http(error.to_string())).map(|mut guard| guard.push(_method.to_owned()));
        let result = self
            .merge
            .clone()
            .unwrap_or_else(|| Err(GithubError::Http("unexpected merge call".to_owned())));
        async move {
            recorded?;
            result
        }
    }

    fn close_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        let result = self
            .close
            .clone()
            .unwrap_or_else(|| Err(GithubError::Http("unexpected close call".to_owned())));
        async move { result }
    }

    fn repository(
        &self,
        _owner: &str,
        _name: &str,
    ) -> impl Future<Output = Result<RepositoryDetails, GithubError>> + Send {
        let result = self
            .repository
            .clone()
            .unwrap_or_else(|| Err(GithubError::Http("unexpected repository call".to_owned())));
        async move { result }
    }

    fn create_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _request: CreatePullRequest<'_>,
    ) -> impl Future<Output = Result<PullRequest, GithubError>> + Send {
        let recorded = self.create_calls.lock().map_err(|error| GithubError::Http(error.to_string())).map(|mut guard| { *guard += 1; });
        let result = self.created.clone().unwrap_or_else(|| {
            Err(GithubError::Http(
                "unexpected create pull request call".to_owned(),
            ))
        });
        async move {
            recorded?;
            result
        }
    }

    fn find_open_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _head_branch: &str,
    ) -> impl Future<Output = Result<Option<PullRequest>, GithubError>> + Send {
        let recorded = self.find_calls.lock().map_err(|error| GithubError::Http(error.to_string())).map(|mut guard| { *guard += 1; });
        let result = self.open_pull_request.clone().unwrap_or(Ok(None));
        async move {
            recorded?;
            result
        }
    }
}

fn merged_details() -> PullRequestDetails {
    PullRequestDetails {
        merged: true,
        merge_commit_sha: Some("a".repeat(40)),
        ..details()
    }
}

fn open_pull_request() -> PullRequest {
    PullRequest {
        number: 123,
        html_url: "https://github.com/acme/widgets/pull/123".to_owned(),
        state: "open".to_owned(),
        merged: false,
        head_branch: "run_api/run".to_owned(),
    }
}

fn scope() -> RunScope {
    RunScope {
        org_id: "org".to_owned(),
        project_id: "project".to_owned(),
        run_id: uuid::Uuid::nil(),
        external_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
    }
}

fn link() -> PullRequestLink {
    PullRequestLink {
        owner: "acme".to_owned(),
        repo: "widgets".to_owned(),
        number: 123,
    }
}

fn details() -> PullRequestDetails {
    PullRequestDetails {
        title: "Title".to_owned(),
        state: "open".to_owned(),
        draft: false,
        merged: false,
        additions: 4,
        deletions: 2,
        changed_files: 1,
        author: PullRequestAuthor {
            login: "octocat".to_owned(),
        },
        head_branch: "run_api/run".to_owned(),
        head_sha: Some("b".repeat(40)),
        base_branch: "main".to_owned(),
        timestamps: PullRequestTimestamps {
            created_at: "2027-01-01T00:00:00Z".to_owned(),
            updated_at: "2027-01-01T00:00:00Z".to_owned(),
        },
        body: None,
        merged_at: None,
        merge_commit_sha: None,
        mergeable: Some(true),
    }
}

async fn new_service(
    mut runs: FakeRuns,
    github: Option<FakeGithub>,
) -> Result<PullRequestService<FakeRuns, FakeGithub>, Box<dyn std::error::Error>> {
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    let pool = sqlx::PgPool::connect(&url).await?;
    let store = PullRequestStore::new(pool);
    store.install_schema().await?;
    if let Ok(scope) = &mut runs.scope {
        scope.project_id = uuid::Uuid::new_v4().to_string();
        scope.run_id = uuid::Uuid::new_v4();
    }
    let github = github.map(|mut github| {
        if let (Some(_), Ok(scope)) = (&github.merge, &runs.scope) {
            github.merge_target = Some(format!("fixture/{}", scope.run_id));
        }
        github
    });
    Ok(PullRequestService::new(runs, store, github).with_clock(|| Timestamp::constant(1_700_000_000, 0)))
}

#[tokio::test]
async fn pending_create_replays_and_reschedules_the_same_request() -> Result<(), Box<dyn std::error::Error>> {
    let runs = FakeRuns::ready(scope());
    let enqueued = runs.enqueued.clone();
    let service = new_service(runs, Some(FakeGithub::default())).await?;
    let mut runs = service.runs.clone();
    let request = CreateRunPullRequestRequest {
        force: false,
        model: Some("model-a".to_owned()),
    };
    let (status, first) = service.create(&scope().external_id, request).await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(status, 202);
    assert_eq!(first.status, PullRequestCreationStatus::Pending);
    let (status, replay) = service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: true,
                model: Some("model-b".to_owned()),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(status, 202);
    assert_eq!(replay, first);
    assert_eq!(service.creation(&scope().external_id).await.map_err(|error| format!("{error:?}"))?, first);

    let mut invalid_inputs = clone_valid(runs.inputs.as_ref().map_err(|error| format!("{error:?}"))?);
    invalid_inputs.diff.clear();
    invalid_inputs.normalized_origin = "https://github.com:444/acme/widgets".to_owned();
    runs.inputs = Ok(invalid_inputs);
    runs.model = Err(RunFacadeError::Unavailable("missing model".to_owned()));
    let service: PullRequestService<FakeRuns, FakeGithub> =
        PullRequestService::new(runs, service.store.clone(), None);
    let (status, replay) = service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: true,
                model: None,
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(status, 202);
    assert_eq!(replay, first);
    let actual_scope = service.runs.scope.as_ref().map_err(|error| format!("{error:?}"))?;
    assert_eq!(
        enqueued.lock().map_err(|error| error.to_string())?.as_slice(),
        &[
            (actual_scope.clone(), first.requested_at),
            (actual_scope.clone(), first.requested_at),
            (actual_scope.clone(), first.requested_at),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn failed_creation_retries_with_a_new_id_and_success_conflicts() -> Result<(), Box<dyn std::error::Error>> {
    let runs = FakeRuns::ready(scope());
    let enqueued = runs.enqueued.clone();
    let service = new_service(runs, Some(FakeGithub::default())).await?;
    let (status, first) = service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: None,
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(status, 202);
    let run = enqueued.lock().map_err(|error| error.to_string())?.first().ok_or("expected enqueued creation")?.0.clone();
    assert!(
        service
            .store
            .complete_creation(
                &run,
                &first.id,
                CreationOutcome::Failed("GitHub unavailable".to_owned()),
                Timestamp::from_second(1_700_000_001)?,
            )
            .await?
    );

    let (status, retry) = service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: true,
                model: Some("model-b".to_owned()),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(status, 202);
    assert_ne!(retry.id, first.id);
    assert_eq!(retry.model, "model-b");
    assert!(retry.force);
    assert_eq!(enqueued.lock().map_err(|error| error.to_string())?.len(), 2);

    assert!(
        service
            .store
            .complete_creation(
                &run,
                &retry.id,
                CreationOutcome::Succeeded(link()),
                Timestamp::from_second(1_700_000_002)?,
            )
            .await?
    );
    let error = expected_error(service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: None,
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::Conflict);
    assert_eq!(error.code.as_deref(), Some("pull_request_exists"));
    assert_eq!(enqueued.lock().map_err(|error| error.to_string())?.len(), 2);
    Ok(())
}

#[tokio::test]
async fn create_reports_run_validation_and_integration_errors() -> Result<(), Box<dyn std::error::Error>> {
    let mut runs = FakeRuns::ready(scope());
    runs.scope = Err(RunFacadeError::NotFound);
    let error = expected_error(new_service(runs, None)
        .await?
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: None,
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::NotFound);

    let mut runs = FakeRuns::ready(scope());
    runs.inputs = Err(CreateValidationError::EmptyDiff);
    let error = expected_error(new_service(runs, Some(FakeGithub::default()))
        .await?
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: None,
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::BadRequest);
    assert_eq!(error.code.as_deref(), Some("empty_diff"));

    let error = expected_error(new_service(FakeRuns::ready(scope()), None)
        .await?
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: None,
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::IntegrationUnavailable);
    assert_eq!(error.code.as_deref(), Some("integration_unavailable"));
    Ok(())
}

#[tokio::test]
async fn link_validation_and_project_isolation_match_consumers() -> Result<(), Box<dyn std::error::Error>> {
    let service = new_service(FakeRuns::ready(scope()), None).await?;
    let error = expected_error(service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: "https://gitlab.com/acme/widgets/-/merge_requests/42".to_owned(),
            },
        )
        .await)?;
    assert_eq!(
        error.code.as_deref(),
        Some("unsupported_pull_request_provider")
    );

    let linked = service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: "https://github.com/other/repo/pull/987".to_owned(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(linked.owner, "other");
    assert_eq!(linked.repo, "repo");
    assert_eq!(linked.number, 987);
    assert_eq!(linked.html_url, "https://github.com/other/repo/pull/987");

    let mut foreign = FakeRuns::ready(RunScope {
        project_id: "foreign".to_owned(),
        ..scope()
    });
    foreign.scope = Ok(RunScope {
        project_id: "foreign".to_owned(),
        ..scope()
    });
    let error = expected_error(new_service(foreign, None)
        .await?
        .get(&scope().external_id)
        .await)?;
    assert_eq!(error.code.as_deref(), Some("no_stored_record"));
    Ok(())
}

#[tokio::test]
async fn get_uses_the_live_detail_degradation_ladder() -> Result<(), Box<dyn std::error::Error>> {
    let service = new_service(FakeRuns::ready(scope()), None).await?;
    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    let response = service.get(&scope().external_id).await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(response.meta.details_status, "unavailable");
    assert!(
        serde_json::to_value(&response)?["data"]
            .get("details")
            .is_none()
    );
    assert_eq!(
        response.meta.details_unavailable_reason.as_deref(),
        Some("integration_unavailable")
    );

    let github = FakeGithub {
        pull_request: Some(Err(GithubError::Unavailable("offline".to_owned()))),
        ..FakeGithub::default()
    };
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    let response = service.get(&scope().external_id).await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(
        response.meta.details_unavailable_reason.as_deref(),
        Some("fetch_failed")
    );

    let github = FakeGithub {
        pull_request: Some(Ok(details())),
        ..FakeGithub::default()
    };
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    let response = service.get(&scope().external_id).await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(response.meta.details_status, "available");
    let value = serde_json::to_value(&response)?;
    assert!(value["meta"].get("details_unavailable_reason").is_none());
    assert!(value["data"].get("details").is_some());
    assert!(serde_json::to_value(details())?["body"].is_null());
    assert_eq!(response.data.details, Some(details()));
    Ok(())
}

#[test]
fn response_wire_format_omits_only_absent_optional_fields() -> Result<(), Box<dyn std::error::Error>> {
    let link = PullRequestLink {
        owner: "acme".to_owned(),
        repo: "widgets".to_owned(),
        number: 123,
    };
    let response = unavailable(link.clone(), "not_found");
    let value = serde_json::to_value(&response)?;
    assert!(value["data"].get("details").is_none());
    assert_eq!(value["meta"]["details_unavailable_reason"], "not_found");
    let repo = GithubRepoResponse {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
        accessible: false,
        default_branch: None,
        private: None,
        permissions: None,
        install_url: None,
    };
    let value = serde_json::to_value(repo)?;
    assert!(value.get("default_branch").is_some_and(Value::is_null));
    assert!(value.get("private").is_some_and(Value::is_null));
    assert!(value.get("permissions").is_some_and(Value::is_null));
    assert!(value.get("install_url").is_some_and(Value::is_null));
    assert!(
        serde_json::from_value::<CreateRunPullRequestRequest>(
            serde_json::json!({"force": false, "extra": true})
        )
        .is_ok()
    );
    assert!(
        serde_json::from_value::<MergeRunPullRequestRequest>(
            serde_json::json!({"method": "squash", "extra": true})
        )
        .is_ok()
    );
    Ok(())
}

#[tokio::test]
async fn repository_maps_accessibility_and_validation() -> Result<(), Box<dyn std::error::Error>> {
    let github = FakeGithub {
        repository: Some(Ok(RepositoryDetails {
            default_branch: "trunk".to_owned(),
            private: true,
            permissions: Some(serde_json::json!({"push": true})),
        })),
        ..FakeGithub::default()
    };
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    let response = service.repo("acme", "widgets").await.map_err(|error| format!("{error:?}"))?;
    assert!(response.accessible);
    assert_eq!(response.default_branch.as_deref(), Some("trunk"));
    let error = expected_error(service.repo("acme", "n@me").await)?;
    assert_eq!(error.status, ApiErrorKind::BadRequest);

    let github = FakeGithub {
        repository: Some(Err(GithubError::NotFound)),
        ..FakeGithub::default()
    };
    let response = new_service(FakeRuns::ready(scope()), Some(github))
        .await?
        .repo("acme", "widgets")
        .await.map_err(|error| format!("{error:?}"))?;
    assert!(!response.accessible);
    assert_eq!(response.install_url, None);

    let error = expected_error(new_service(FakeRuns::ready(scope()), None)
        .await?
        .repo("acme", "widgets")
        .await)?;
    assert_eq!(error.status, ApiErrorKind::IntegrationUnavailable);
    assert_eq!(error.code, None);
    assert!(error.detail.starts_with("GITHUB_TOKEN is not configured"));
    Ok(())
}

#[test]
fn creation_validation_covers_each_public_failure() {
    let valid = RunPullRequestInputs {
        goal: String::new(),
        base_branch: "main".to_owned(),
        run_branch: "run_api/run".to_owned(),
        final_git_sha: "abc".to_owned(),
        diff: "diff".to_owned(),
        conclusion: Some("succeeded".to_owned()),
        successful: true,
        normalized_origin: "https://github.com/acme/widgets.git".to_owned(),
    };
    assert_eq!(validate_creation_inputs(&valid, false), Ok(()));
    let cases = [
        (
            RunPullRequestInputs {
                normalized_origin: String::new(),
                ..clone_valid(&valid)
            },
            CreateValidationError::MissingRepoOrigin,
        ),
        (
            RunPullRequestInputs {
                base_branch: String::new(),
                ..clone_valid(&valid)
            },
            CreateValidationError::MissingBaseBranch,
        ),
        (
            RunPullRequestInputs {
                run_branch: String::new(),
                ..clone_valid(&valid)
            },
            CreateValidationError::MissingRunBranch,
        ),
        (
            RunPullRequestInputs {
                diff: " \n".to_owned(),
                ..clone_valid(&valid)
            },
            CreateValidationError::EmptyDiff,
        ),
        (
            RunPullRequestInputs {
                conclusion: None,
                ..clone_valid(&valid)
            },
            CreateValidationError::RunNotFinished,
        ),
        (
            RunPullRequestInputs {
                final_git_sha: String::new(),
                ..clone_valid(&valid)
            },
            CreateValidationError::MissingFinalGitCommit,
        ),
        (
            RunPullRequestInputs {
                successful: false,
                conclusion: Some("failed".to_owned()),
                ..clone_valid(&valid)
            },
            CreateValidationError::RunNotSuccessful("failed".to_owned()),
        ),
        (
            RunPullRequestInputs {
                normalized_origin: "https://gitlab.com/acme/widgets.git".to_owned(),
                ..clone_valid(&valid)
            },
            CreateValidationError::UnsupportedHost("gitlab.com".to_owned()),
        ),
    ];
    for (inputs, expected) in cases {
        assert_eq!(validate_creation_inputs(&inputs, false), Err(expected));
    }
    assert!(
        validate_creation_inputs(
            &RunPullRequestInputs {
                successful: false,
                ..clone_valid(&valid)
            },
            true
        )
        .is_ok()
    );
}

fn clone_valid(inputs: &RunPullRequestInputs) -> RunPullRequestInputs {
    RunPullRequestInputs {
        goal: inputs.goal.clone(),
        base_branch: inputs.base_branch.clone(),
        run_branch: inputs.run_branch.clone(),
        final_git_sha: inputs.final_git_sha.clone(),
        diff: inputs.diff.clone(),
        conclusion: inputs.conclusion.clone(),
        successful: inputs.successful,
        normalized_origin: inputs.normalized_origin.clone(),
    }
}

#[test]
fn creation_origin_accepts_upstream_github_repository_urls() -> Result<(), Box<dyn std::error::Error>> {
    let valid = RunPullRequestInputs {
        goal: String::new(),
        base_branch: "main".to_owned(),
        run_branch: "run_api/run".to_owned(),
        final_git_sha: "abc".to_owned(),
        diff: "diff".to_owned(),
        conclusion: Some("succeeded".to_owned()),
        successful: true,
        normalized_origin: "https://github.com/acme/widgets.git".to_owned(),
    };
    for origin in [
        "https://github.com/acme/widgets",
        "https://github.com/acme/widgets.git",
        "https://github.com/acme/widgets/",
        "https://github.com:443/acme/widgets",
        "https://github.com:443/acme/widgets.git",
    ] {
        let inputs = RunPullRequestInputs {
            normalized_origin: origin.to_owned(),
            ..clone_valid(&valid)
        };
        assert!(validate_creation_inputs(&inputs, false).is_ok(), "{origin}");
    }
    for origin in [
        "https://github.com/acme/widgets/issues",
        "https://github.com/acme/widgets.git/issues",
        "https://github.com/acme/widgets//",
        "https://github.com/acme//widgets",
        "https://github.com/acme/widgets/.",
        "https://github.com/acme/widgets/%2E",
        "https://github.com/acme/widgets%2Fissues",
        "https://github.com/acme/widgets%5Cissues",
        "https://github.com/acme%2Fwidgets",
        "https://github.com:444/acme/widgets",
        "https://user@github.com/acme/widgets",
        "https://github.com/acme/widgets?x=1",
        "https://github.com/acme/widgets#fragment",
    ] {
        let inputs = RunPullRequestInputs {
            normalized_origin: origin.to_owned(),
            ..clone_valid(&valid)
        };
        let error = expected_error(validate_creation_inputs(&inputs, false))?;
        assert!(
            matches!(error, CreateValidationError::InvalidOrigin(_)),
            "{origin}"
        );
        assert_eq!(
            validation_error(error).code.as_deref(),
            Some("invalid_repo_origin")
        );
    }
    Ok(())
}

#[test]
fn merge_method_rejects_unknown_values() {
    assert!(
        serde_json::from_value::<MergeRunPullRequestRequest>(
            serde_json::json!({"method": "fastforward"})
        )
        .is_err()
    );
    assert!(matches!(
        PullRequestLink::from_github_url("https://github.com/acme/widgets/issue/1"),
        Err(LinkUrlError::Invalid(_))
    ));
}

#[test]
fn pull_request_details_emit_nullable_github_fields() -> Result<(), Box<dyn std::error::Error>> {
    let value = serde_json::to_value(details())?;
    assert!(value.get("body").is_some_and(Value::is_null));
    assert!(value.get("merged_at").is_some_and(Value::is_null));
    assert_eq!(value["mergeable"], true);
    assert_eq!(value["author"]["login"], "octocat");
    assert_eq!(value["timestamps"]["created_at"], "2027-01-01T00:00:00Z");
    Ok(())
}

#[tokio::test]
async fn create_after_link_conflicts_and_creation_poll_reports_absence() -> Result<(), Box<dyn std::error::Error>> {
    let service = new_service(FakeRuns::ready(scope()), Some(FakeGithub::default())).await?;
    let error = expected_error(service.creation(&scope().external_id).await)?;
    assert_eq!(error.status, ApiErrorKind::NotFound);
    assert_eq!(error.code.as_deref(), Some("no_pull_request_creation"));
    assert_eq!(
        error.detail,
        "No explicit pull request creation was requested for this run."
    );

    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    let error = expected_error(service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: Some("model-a".to_owned()),
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::Conflict);
    assert_eq!(error.code.as_deref(), Some("pull_request_exists"));
    assert_eq!(
        error.detail,
        format!("Pull request already exists at {}", link().html_url())
    );
    Ok(())
}

#[tokio::test]
async fn unlink_returns_the_link_once_then_reports_no_stored_record() -> Result<(), Box<dyn std::error::Error>> {
    let service = new_service(FakeRuns::ready(scope()), None).await?;
    let error = expected_error(service.unlink(&scope().external_id).await)?;
    assert_eq!(error.status, ApiErrorKind::NotFound);
    assert_eq!(error.code.as_deref(), Some("no_stored_record"));

    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    let removed = service.unlink(&scope().external_id).await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(removed.number, 123);
    assert_eq!(removed.html_url, link().html_url());
    let error = expected_error(service.unlink(&scope().external_id).await)?;
    assert_eq!(error.status, ApiErrorKind::NotFound);
    assert_eq!(error.code.as_deref(), Some("no_stored_record"));
    Ok(())
}

#[tokio::test]
async fn link_errors_carry_upstream_codes_and_messages() -> Result<(), Box<dyn std::error::Error>> {
    let service = new_service(FakeRuns::ready(scope()), None).await?;
    let error = expected_error(service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: "https://gitlab.com/acme/widgets/-/merge_requests/42".to_owned(),
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::BadRequest);
    assert_eq!(
        error.code.as_deref(),
        Some("unsupported_pull_request_provider")
    );
    assert_eq!(
        error.detail,
        "Pull request link must be a GitHub pull request URL like https://github.com/owner/repo/pull/123."
    );

    let error = expected_error(service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: "https://github.com/acme/widgets/issue/1".to_owned(),
            },
        )
        .await)?;
    assert_eq!(error.code.as_deref(), Some("invalid_pull_request_url"));
    assert_eq!(
        error.detail,
        "Pull request link must use https://github.com/owner/repo/pull/123."
    );
    Ok(())
}

include!("pull_requests-merge-tests.rs");
