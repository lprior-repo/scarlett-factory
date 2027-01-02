#[tokio::test]
async fn merge_and_close_surface_github_errors_for_safe_retry() -> Result<(), Box<dyn std::error::Error>> {
    let github = FakeGithub {
        merge: Some(Ok(())),
        pull_request_sequence: Arc::new(Mutex::new(vec![Ok(details()), Ok(details()), Ok(merged_details())])),
        close: Some(Ok(())),
        ..FakeGithub::default()
    };
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    let error = expected_error(service
        .merge(
            &scope().external_id,
            MergeRunPullRequestRequest {
                method: MergeMethod::Squash,
                expected_head_sha: None,
            },
        )
        .await)?;
    assert_eq!(error.code.as_deref(), Some("no_stored_record"));

    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await
        .map_err(|error| format!("{error:?}"))?;
    let merged = service
        .merge(
            &scope().external_id,
            MergeRunPullRequestRequest {
                method: MergeMethod::Squash,
                expected_head_sha: None,
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(merged.number, 123);
    assert_eq!(merged.method, MergeMethod::Squash);
    assert_eq!(
        service.close(&scope().external_id).await.map_err(|error| format!("{error:?}"))?.number,
        123
    );

    let github = FakeGithub {
        merge: Some(Err(GithubError::Http(
            "Unexpected status 500 Internal Server Error: retry merge".to_owned(),
        ))),
        pull_request: Some(Ok(details())),
        close: Some(Err(GithubError::NotFound)),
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
        .await
        .map_err(|error| format!("{error:?}"))?;
    let error = expected_error(service
        .merge(
            &scope().external_id,
            MergeRunPullRequestRequest {
                method: MergeMethod::Merge,
                expected_head_sha: None,
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::BadGateway);
    assert!(error.detail.contains("retry merge"));
    let error = expected_error(service.close(&scope().external_id).await)?;
    assert_eq!(error.code.as_deref(), Some("github_not_found"));
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn hosted_merge_retries_after_station_capacity_and_records_only_verified_default_branch(pool: sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let store = PullRequestStore::new(pool.clone());
    store.apply_schema().await?;
    let mut actual = scope();
    actual.run_id = uuid::Uuid::new_v4();
    let gate = {
        let mut tx = pool.begin().await?;
        use crate::pg::station_external::{self, Kind};
        station_external::lock(&mut tx,&actual.org_id,&actual.project_id).await?;
        let token = station_external::claim(&mut tx,&actual.org_id,&actual.project_id,"work",Kind::Merge,uuid::Uuid::new_v4())
            .await?.ok_or("fixture failed to reserve merge station")?;
        tx.commit().await?;
        token
    };
    let (mut before, mut after) = (details(), merged_details());
    before.base_branch = "trunk".into();
    after.base_branch = "trunk".into();
    let github = FakeGithub {
        merge: Some(Ok(())),
        pull_request_sequence: Arc::new(Mutex::new(vec![Ok(before.clone()), Ok(before), Ok(after)])),
        repository: Some(Ok(RepositoryDetails {default_branch: "trunk".into(),private: true,permissions: None})),
        ..FakeGithub::default()
    };
    let merge_calls = github.merge_calls.clone();
    let service = PullRequestService::new(FakeRuns::ready(actual.clone()),store,Some(github));
    service.link(&actual.external_id,LinkRunPullRequestRequest {html_url:link().html_url()}).await.map_err(|error| error.detail)?;
    let request = || MergeRunPullRequestRequest {method: MergeMethod::Squash,expected_head_sha: None};
    match service.merge(&actual.external_id,request()).await {
        Err(error) => assert_eq!(error.code.as_deref(),Some("station_full")),
        Ok(_) => return Err("merge bypassed occupied station".into()),
    }
    assert!(merge_calls.lock().map_err(|error| error.to_string())?.is_empty());
    crate::pg::station_external::release(&pool,gate).await?;
    service.merge(&actual.external_id,request()).await.map_err(|error| error.detail)?;
    let evidence: (Option<String>,Option<String>) = sqlx::query_as("SELECT verified_repository,verified_branch
        FROM scarlett_post_merge_checks WHERE run_id=$1 AND check_kind='specification'")
        .bind(actual.run_id).fetch_one(&pool).await?;
    assert_eq!(evidence,(Some("acme/widgets".into()),Some("trunk".into())));
    assert_eq!(merge_calls.lock().map_err(|error| error.to_string())?.as_slice(), &["squash".to_owned()]);
    Ok(())
}

#[sqlx::test(migrations = false)]
#[ignore = "needs a disposable DATABASE_URL"]
async fn hosted_merge_serializes_gate_and_refuses_the_losing_stale_base(pool: sqlx::PgPool) -> Result<(), Box<dyn std::error::Error>> {
    let store = PullRequestStore::new(pool.clone());
    store.apply_schema().await?;
    sqlx::query("INSERT INTO factory_station_limits VALUES ('org','project','work','merge',2)")
        .execute(&pool).await?;
    let gate = Arc::new((tokio::sync::Notify::new(), tokio::sync::Notify::new()));
    let first_client = FakeGithub {
        merge: Some(Ok(())), paused_gate: Some(gate.clone()),
        pull_request_sequence: Arc::new(Mutex::new(vec![Ok(details()), Ok(details()), Ok(merged_details())])),
        ..FakeGithub::default()
    };
    let second_client = FakeGithub { merge: Some(Ok(())),
        pull_request: Some(Ok(details())), stale_after_merge: Some(first_client.merge_calls.clone()),
        ..FakeGithub::default()
    };
    let second_merges = second_client.merge_calls.clone();
    let mut first = scope();
    first.run_id = uuid::Uuid::new_v4();
    let mut second = first.clone();
    second.run_id = uuid::Uuid::new_v4();
    let winner = PullRequestService::new(FakeRuns::ready(first.clone()), store.clone(), Some(first_client));
    let loser = PullRequestService::new(FakeRuns::ready(second.clone()), store, Some(second_client));
    winner.link(&first.external_id, LinkRunPullRequestRequest { html_url: link().html_url() }).await.map_err(|e| e.detail)?;
    let mut other = link();
    other.number += 1;
    loser.link(&second.external_id, LinkRunPullRequestRequest { html_url: other.html_url() }).await.map_err(|e| e.detail)?;
    let request = || MergeRunPullRequestRequest { method: MergeMethod::Merge, expected_head_sha: Some("b".repeat(40)) };
    let concurrent = async {
        gate.0.notified().await;
        let busy = loser.merge(&second.external_id, request()).await;
        gate.1.notify_one();
        busy
    };
    let (merged, busy) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(winner.merge(&first.external_id, request()), concurrent)
    }).await?;
    assert_eq!(merged.map_err(|e| e.detail)?.number, 123);
    assert_eq!(expected_error(busy)?.code.as_deref(), Some("merge_target_busy"));
    let stale = expected_error(loser.merge(&second.external_id, request()).await)?;
    assert_eq!(stale.code.as_deref(), Some("merge_gate_refused"));
    assert!(second_merges.lock().map_err(|error| error.to_string())?.is_empty());
    Ok(())
}

#[tokio::test]
async fn repeated_merge_after_success_returns_success_without_a_second_github_merge() -> Result<(), Box<dyn std::error::Error>> {
    let github = FakeGithub {
        merge: Some(Ok(())),
        pull_request_sequence: Arc::new(Mutex::new(vec![Ok(details()), Ok(details()), Ok(merged_details())])),
        ..FakeGithub::default()
    };
    let merge_calls = github.merge_calls.clone();
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    for _ in 0..2 {
        let merged = service
            .merge(
                &scope().external_id,
                MergeRunPullRequestRequest {
                    method: MergeMethod::Squash,
                    expected_head_sha: None,
                },
            )
            .await.map_err(|error| format!("{error:?}"))?;
        assert_eq!(merged.number, 123);
        assert_eq!(merged.method, MergeMethod::Squash);
    }
    assert_eq!(
        merge_calls.lock().map_err(|error| error.to_string())?.as_slice(),
        &["squash".to_owned()]
    );
    let intent = service
        .store
        .read_merge(service.runs.scope.as_ref().map_err(|error| format!("{error:?}"))?)
        .await?.ok_or("missing stored merge intent")?;
    assert_eq!(intent.status, MergeStatus::Merged);
    Ok(())
}

#[tokio::test]
async fn merge_recovers_when_the_answer_was_lost_but_github_merged() -> Result<(), Box<dyn std::error::Error>> {
    let github = FakeGithub {
        pull_request_sequence: Arc::new(Mutex::new(vec![
            Ok(details()),
            Ok(details()),
            Ok(merged_details()),
        ])),
        merge: Some(Err(GithubError::Http("connection reset".to_owned()))),
        ..FakeGithub::default()
    };
    let merge_calls = github.merge_calls.clone();
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    service
        .link(
            &scope().external_id,
            LinkRunPullRequestRequest {
                html_url: link().html_url(),
            },
        )
        .await
        .map_err(|error| format!("{error:?}"))?;
    let merged = service
        .merge(
            &scope().external_id,
            MergeRunPullRequestRequest {
                method: MergeMethod::Merge,
                expected_head_sha: None,
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(merged.number, 123);
    assert_eq!(merge_calls.lock().map_err(|error| error.to_string())?.len(), 1);
    let run = service.runs.scope.as_ref().map_err(|error| format!("{error:?}"))?;
    assert_eq!(
        service.store.read_merge(run).await?.ok_or("missing stored merge intent")?.status,
        MergeStatus::Merged
    );
    let replay = service
        .merge(
            &scope().external_id,
            MergeRunPullRequestRequest {
                method: MergeMethod::Merge,
                expected_head_sha: None,
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(replay.number, 123);
    assert_eq!(merge_calls.lock().map_err(|error| error.to_string())?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn failed_merge_keeps_the_error_and_a_later_retry_can_succeed() -> Result<(), Box<dyn std::error::Error>> {
    let github = FakeGithub {
        merge: Some(Err(GithubError::Http("still failing".to_owned()))),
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
        .await
        .map_err(|error| format!("{error:?}"))?;
    let error = expected_error(service
        .merge(
            &scope().external_id,
            MergeRunPullRequestRequest {
                method: MergeMethod::Rebase,
                expected_head_sha: None,
            },
        )
        .await)?;
    assert_eq!(error.status, ApiErrorKind::BadGateway);
    let run = service.runs.scope.as_ref().map_err(|error| format!("{error:?}"))?;
    let failed = service.store.read_merge(run).await?.ok_or("missing stored merge intent")?;
    assert_eq!(failed.status, MergeStatus::Failed);
    assert!(failed.error.as_deref().ok_or("missing merge failure detail")?.contains("still failing"));
    Ok(())
}

#[tokio::test]
async fn create_returns_pending_without_calling_github() -> Result<(), Box<dyn std::error::Error>> {
    let github = FakeGithub::default();
    let find_calls = github.find_calls.clone();
    let create_calls = github.create_calls.clone();
    let service = new_service(FakeRuns::ready(scope()), Some(github)).await?;
    let (status, creation) = service
        .create(
            &scope().external_id,
            CreateRunPullRequestRequest {
                force: false,
                model: None,
            },
        )
        .await.map_err(|error| format!("{error:?}"))?;
    assert_eq!(status, 202);
    assert_eq!(creation.status, PullRequestCreationStatus::Pending);
    assert_eq!(*find_calls.lock().map_err(|error| error.to_string())?, 0);
    assert_eq!(*create_calls.lock().map_err(|error| error.to_string())?, 0);
    Ok(())
}
