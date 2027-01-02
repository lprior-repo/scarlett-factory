use std::future::Future;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;

use super::*;
use crate::run_api::github::{CreatePullRequest, PullRequest, PullRequestDetails};
use crate::run_api::store::{CreateValidationError, RunFacadeError, RunPullRequestInputs, RunScope};

#[derive(Clone)]
struct FakeRuns {
    scope: RunScope,
    inputs: RunPullRequestInputs,
}

impl FakeRuns {
    fn ready(scope: RunScope) -> Self {
        Self {
            scope,
            inputs: RunPullRequestInputs {
                goal: "Fix the flaky test".to_owned(),
                base_branch: "main".to_owned(),
                run_branch: "scarlett/run-1".to_owned(),
                final_git_sha: "abc123".to_owned(),
                diff: "diff --git a/a b/a\n".to_owned(),
                conclusion: Some("succeeded".to_owned()),
                successful: true,
                normalized_origin: "https://github.com/acme/widgets.git".to_owned(),
            },
        }
    }
}

impl RunFacade for FakeRuns {
    fn scope(
        &self,
        _external_run_id: &str,
    ) -> impl Future<Output = Result<RunScope, RunFacadeError>> + Send {
        let scope = self.scope.clone();
        async move { Ok(scope) }
    }

    fn pull_request_inputs(
        &self,
        _scope: &RunScope,
        _force: bool,
    ) -> impl Future<Output = Result<RunPullRequestInputs, CreateValidationError>> + Send {
        let inputs = RunPullRequestInputs {
            goal: self.inputs.goal.clone(),
            base_branch: self.inputs.base_branch.clone(),
            run_branch: self.inputs.run_branch.clone(),
            final_git_sha: self.inputs.final_git_sha.clone(),
            diff: self.inputs.diff.clone(),
            conclusion: self.inputs.conclusion.clone(),
            successful: self.inputs.successful,
            normalized_origin: self.inputs.normalized_origin.clone(),
        };
        async move { Ok(inputs) }
    }

    fn default_model(&self) -> impl Future<Output = Result<String, RunFacadeError>> + Send {
        async move { Ok("default-model".to_owned()) }
    }

    fn enqueue_pull_request_creation(
        &self,
        _scope: &RunScope,
        _requested_at: Timestamp,
    ) -> impl Future<Output = Result<(), RunFacadeError>> + Send {
        async move { Ok(()) }
    }
}

#[derive(Clone, Default)]
struct FakeGithub {
    finds: Arc<Mutex<Vec<Option<PullRequest>>>>,
    find_result: Option<Result<Option<PullRequest>, GithubError>>,
    create_result: Option<Result<PullRequest, GithubError>>,
    find_calls: Arc<Mutex<u32>>,
    create_calls: Arc<Mutex<Vec<String>>>,
}

impl FakeGithub {
    fn open(number: u64) -> PullRequest {
        PullRequest {
            number,
            html_url: format!("https://github.com/acme/widgets/pull/{number}"),
            state: "open".to_owned(),
            merged: false,
            head_branch: "scarlett/run-1".to_owned(),
        }
    }
}

impl GithubClient for FakeGithub {
    fn pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
    ) -> impl Future<Output = Result<crate::run_api::github::PullRequestDetails, GithubError>> + Send
    {
        async move { Err(GithubError::Http("unused".to_owned())) }
    }

    fn check_integration(
        &self, _owner: &str, _repo: &str, _number: u64, _candidate: &PullRequestDetails,
    ) -> impl Future<Output = Result<bool, GithubError>> + Send {
        async { Err(GithubError::Unavailable("integration checks unavailable".into())) }
    }
    fn merge_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
        _method: &str,
        _expected_head_sha: Option<&str>,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        async move { Err(GithubError::Http("unused".to_owned())) }
    }

    fn close_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _number: u64,
    ) -> impl Future<Output = Result<(), GithubError>> + Send {
        async move { Err(GithubError::Http("unused".to_owned())) }
    }

    fn repository(
        &self,
        _owner: &str,
        _name: &str,
    ) -> impl Future<Output = Result<crate::run_api::github::RepositoryDetails, GithubError>> + Send
    {
        async move { Err(GithubError::Http("unused".to_owned())) }
    }

    fn create_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        request: CreatePullRequest<'_>,
    ) -> impl Future<Output = Result<PullRequest, GithubError>> + Send {
        self.create_calls
            .lock()
            .unwrap()
            .push(request.title.to_owned());
        let result = self
            .create_result
            .clone()
            .unwrap_or_else(|| Err(GithubError::Http("unexpected create call".to_owned())));
        async move { result }
    }

    fn find_open_pull_request(
        &self,
        _owner: &str,
        _repo: &str,
        _head_branch: &str,
    ) -> impl Future<Output = Result<Option<PullRequest>, GithubError>> + Send {
        *self.find_calls.lock().unwrap() += 1;
        let scripted = {
            let mut finds = self.finds.lock().unwrap();
            (!finds.is_empty()).then(|| finds.remove(0))
        };
        let result = match scripted {
            Some(found) => Ok(found),
            None => self.find_result.clone().unwrap_or(Ok(None)),
        };
        async move { result }
    }
}

fn scope(run: u64) -> RunScope {
    RunScope {
        org_id: "create-worker".to_owned(),
        project_id: "project-a".to_owned(),
        run_id: uuid::Uuid::new_v4(),
        external_id: format!("external-{run}"),
    }
}

fn at(second: u64) -> Timestamp {
    Timestamp::from_second(second.try_into().unwrap()).unwrap()
}

async fn store() -> PullRequestStore {
    assert_eq!(
        std::env::var("SCARLETT_TEST_DISPOSABLE_DB").as_deref(),
        Ok("yes")
    );
    let url = std::env::var("SCARLETT_PG_TEST_URL").expect("disposable SCARLETT_PG_TEST_URL");
    let parsed: sqlx::postgres::PgConnectOptions = url.parse().expect("PostgreSQL URL");
    assert!(matches!(
        parsed.get_host(),
        "localhost" | "127.0.0.1" | "::1"
    ));
    let pool = sqlx::PgPool::connect(&url)
        .await
        .expect("connect disposable PostgreSQL");
    let store = PullRequestStore::new(pool);
    store.install_schema().await.expect("install schema");
    store
}

async fn pending(store: &PullRequestStore, run: &RunScope) -> PullRequestCreation {
    match store
        .request_creation(run, "default-model", false, at(10))
        .await
        .unwrap()
    {
        crate::run_api::store::RequestCreation::Accepted(creation) => creation,
        other => panic!("expected a new creation, got {other:?}"),
    }
}

#[tokio::test]
async fn worker_links_an_existing_open_pull_request_without_creating_another() {
    let store = store().await;
    let run = scope(1);
    let creation = pending(&store, &run).await;
    let github = FakeGithub {
        find_result: Some(Ok(Some(FakeGithub::open(321)))),
        ..FakeGithub::default()
    };
    let create_calls = github.create_calls.clone();
    perform_creation(
        &store,
        &github,
        &FakeRuns::ready(run.clone()),
        &run,
        &creation.id,
    )
    .await
    .unwrap();
    assert_eq!(*github.find_calls.lock().unwrap(), 1);
    assert!(create_calls.lock().unwrap().is_empty());
    let linked = store.link(&run).await.unwrap().unwrap();
    assert_eq!(linked.owner, "acme");
    assert_eq!(linked.repo, "widgets");
    assert_eq!(linked.number, 321);
    let finished = store.creation(&run).await.unwrap().unwrap();
    assert_eq!(finished.status, PullRequestCreationStatus::Succeeded);
}

#[tokio::test]
async fn worker_creates_the_pull_request_when_none_is_open() {
    let store = store().await;
    let run = scope(2);
    let creation = pending(&store, &run).await;
    let github = FakeGithub {
        create_result: Some(Ok(FakeGithub::open(654))),
        ..FakeGithub::default()
    };
    let create_calls = github.create_calls.clone();
    perform_creation(
        &store,
        &github,
        &FakeRuns::ready(run.clone()),
        &run,
        &creation.id,
    )
    .await
    .unwrap();
    assert_eq!(
        create_calls.lock().unwrap().as_slice(),
        &["Fix the flaky test".to_owned()]
    );
    assert_eq!(store.link(&run).await.unwrap().unwrap().number, 654);
}

#[tokio::test]
async fn worker_recovers_when_the_create_answer_was_lost() {
    let store = store().await;
    let run = scope(3);
    let creation = pending(&store, &run).await;
    let github = FakeGithub {
        finds: Arc::new(Mutex::new(vec![None, Some(FakeGithub::open(777))])),
        create_result: Some(Err(GithubError::Http("connection reset".to_owned()))),
        ..FakeGithub::default()
    };
    perform_creation(
        &store,
        &github,
        &FakeRuns::ready(run.clone()),
        &run,
        &creation.id,
    )
    .await
    .unwrap();
    assert_eq!(*github.find_calls.lock().unwrap(), 2);
    assert_eq!(store.link(&run).await.unwrap().unwrap().number, 777);
}

#[tokio::test]
async fn worker_marks_the_creation_failed_and_a_replay_does_nothing() {
    let store = store().await;
    let run = scope(4);
    let creation = pending(&store, &run).await;
    let github = FakeGithub {
        create_result: Some(Err(GithubError::Http("still failing".to_owned()))),
        ..FakeGithub::default()
    };
    let error = perform_creation(
        &store,
        &github,
        &FakeRuns::ready(run.clone()),
        &run,
        &creation.id,
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("still failing"));
    let failed = store.creation(&run).await.unwrap().unwrap();
    assert_eq!(failed.status, PullRequestCreationStatus::Failed);
    assert!(failed.error.as_deref().unwrap().contains("still failing"));
    let find_calls = github.find_calls.clone();
    perform_creation(
        &store,
        &github,
        &FakeRuns::ready(run.clone()),
        &run,
        &creation.id,
    )
    .await
    .unwrap();
    assert_eq!(*find_calls.lock().unwrap(), 2);
    assert_eq!(store.link(&run).await.unwrap(), None);
}

#[tokio::test]
async fn worker_ignores_a_stale_creation_id_and_an_unknown_scope() {
    let store = store().await;
    let run = scope(5);
    let creation = pending(&store, &run).await;
    let github = FakeGithub::default();
    perform_creation(
        &store,
        &github,
        &FakeRuns::ready(run.clone()),
        &run,
        "stale-id",
    )
    .await
    .unwrap();
    perform_creation(
        &store,
        &github,
        &FakeRuns::ready(scope(6)),
        &scope(6),
        &creation.id,
    )
    .await
    .unwrap();
    assert_eq!(*github.find_calls.lock().unwrap(), 0);
    assert_eq!(
        store.creation(&run).await.unwrap().unwrap().status,
        PullRequestCreationStatus::Pending
    );
}
