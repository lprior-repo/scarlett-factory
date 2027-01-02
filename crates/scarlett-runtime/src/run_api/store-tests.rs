use jiff::Timestamp;
use sqlx::PgPool;
use uuid::Uuid;

use super::*;

fn scope(project: &str, run: u64) -> RunScope {
    RunScope {
        org_id: "run-api-tests".to_owned(),
        project_id: project.to_owned(),
        run_id: Uuid::from_u64_pair(0, run),
        external_id: format!("external-{run}"),
    }
}

fn link(number: u64) -> PullRequestLink {
    PullRequestLink {
        owner: "example-org".to_owned(),
        repo: "run_api".to_owned(),
        number,
    }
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
    let pool = PgPool::connect(&url)
        .await
        .expect("connect disposable PostgreSQL");
    let store = PullRequestStore::new(pool);
    store.install_schema().await.expect("install Scarlett schema");
    store
}

fn at(second: u64) -> Timestamp {
    Timestamp::from_second(second.try_into().unwrap()).unwrap()
}

#[tokio::test]
async fn link_is_project_scoped_replaceable_and_unlink_preserves_creation() {
    let store = store().await;
    let first = scope("project-a", 1);
    let second = scope("project-b", 1);
    assert_eq!(store.link(&first).await.unwrap(), None);
    store.link_replace(&first, &link(7), at(10)).await.unwrap();
    store.link_replace(&second, &link(8), at(11)).await.unwrap();
    assert_eq!(store.link(&first).await.unwrap(), Some(link(7)));
    assert_eq!(store.link(&second).await.unwrap(), Some(link(8)));
    store.link_replace(&first, &link(9), at(12)).await.unwrap();
    assert_eq!(store.link(&first).await.unwrap(), Some(link(9)));

    assert!(matches!(
        store.request_creation(&first, "model", false, at(13)).await.unwrap(),
        RequestCreation::AlreadyLinked(linked) if linked == link(9)
    ));
    assert_eq!(store.unlink(&first).await.unwrap(), Some(link(9)));
    assert_eq!(store.link(&first).await.unwrap(), None);
    let RequestCreation::Accepted(creation) = store
        .request_creation(&first, "model", false, at(14))
        .await
        .unwrap()
    else {
        panic!("expected accepted creation");
    };
    assert_eq!(creation.status, PullRequestCreationStatus::Pending);
    assert_eq!(
        store.creation(&first).await.unwrap().unwrap().id,
        creation.id
    );
    assert_eq!(store.unlink(&first).await.unwrap(), None);
    assert!(
        store
            .complete_creation(
                &first,
                &creation.id,
                CreationOutcome::Failed("finished test".to_owned()),
                at(16),
            )
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn creation_keeps_requester_across_replay_and_replaces_it_after_failure() {
    let store = store().await;
    let run = scope(&format!("requester-{}", Uuid::new_v4()), 27);
    let RequestCreation::Accepted(first) = store.request_creation_with(&run, false, at(30), Some("alice"), || async {
        Ok::<_, std::convert::Infallible>("model".to_owned())
    }).await.unwrap() else { panic!("expected creation") };
    let requester = || sqlx::query_scalar::<_, Option<String>>("SELECT requested_by FROM public.scarlett_api_run_pull_requests WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND state='creation'")
        .bind(&run.org_id).bind(&run.project_id).bind(run.run_id).fetch_one(store.pool());
    assert_eq!(requester().await.unwrap().as_deref(), Some("alice"));
    assert!(matches!(store.request_creation_with(&run, false, at(31), Some("bob"), || async {
        Ok::<_, std::convert::Infallible>("model".to_owned())
    }).await.unwrap(), RequestCreation::Pending(_)));
    assert_eq!(requester().await.unwrap().as_deref(), Some("alice"));
    assert!(store.complete_creation(&run, &first.id, CreationOutcome::Failed("failed".into()), at(32)).await.unwrap());
    assert!(matches!(store.request_creation_with(&run, false, at(33), Some("bob"), || async {
        Ok::<_, std::convert::Infallible>("model".to_owned())
    }).await.unwrap(), RequestCreation::Accepted(_)));
    assert_eq!(requester().await.unwrap().as_deref(), Some("bob"));
}

#[tokio::test]
async fn pending_request_replays_same_id_and_completion_is_stale_safe() {
    let store = store().await;
    let run = scope("project-replay", 2);
    let RequestCreation::Accepted(first) = store
        .request_creation(&run, "model-a", false, at(20))
        .await
        .unwrap()
    else {
        panic!("expected accepted creation");
    };
    let RequestCreation::Pending(replayed) = store
        .request_creation(&run, "model-b", true, at(21))
        .await
        .unwrap()
    else {
        panic!("expected pending replay");
    };
    assert_eq!(replayed, first);
    assert_eq!(
        store
            .pending_creations(100)
            .await
            .unwrap()
            .iter()
            .filter(|pending| {
                pending.scope.org_id == run.org_id
                    && pending.scope.project_id == run.project_id
                    && pending.scope.run_id == run.run_id
            })
            .count(),
        1
    );

    assert!(
        !store
            .complete_creation(
                &run,
                "stale-id",
                CreationOutcome::Failed("stale".to_owned()),
                at(22),
            )
            .await
            .unwrap()
    );
    assert_eq!(
        store.creation(&run).await.unwrap().unwrap().status,
        PullRequestCreationStatus::Pending
    );
    assert!(
        store
            .complete_creation(
                &run,
                &first.id,
                CreationOutcome::Succeeded(link(42)),
                at(23),
            )
            .await
            .unwrap()
    );
    assert_eq!(store.link(&run).await.unwrap(), Some(link(42)));
    let completed = store.creation(&run).await.unwrap().unwrap();
    assert_eq!(completed.status, PullRequestCreationStatus::Succeeded);
    assert_eq!(completed.pull_request, Some(link(42)));
    assert!(
        !store
            .complete_creation(
                &run,
                &first.id,
                CreationOutcome::Failed("late".to_owned()),
                at(24),
            )
            .await
            .unwrap()
    );
    assert_eq!(store.link(&run).await.unwrap(), Some(link(42)));
}

#[tokio::test]
async fn failed_creation_can_be_retried_and_success_preserves_history() {
    let store = store().await;
    let run = scope("project-retry", 3);
    let RequestCreation::Accepted(first) = store
        .request_creation(&run, "model", false, at(30))
        .await
        .unwrap()
    else {
        panic!("expected accepted creation");
    };
    assert!(
        store
            .complete_creation(
                &run,
                &first.id,
                CreationOutcome::Failed("GitHub unavailable".to_owned()),
                at(31),
            )
            .await
            .unwrap()
    );
    let failed = store.creation(&run).await.unwrap().unwrap();
    assert_eq!(failed.status, PullRequestCreationStatus::Failed);
    assert_eq!(failed.error.as_deref(), Some("GitHub unavailable"));

    let RequestCreation::Accepted(retry) = store
        .request_creation(&run, "model", true, at(32))
        .await
        .unwrap()
    else {
        panic!("expected retry");
    };
    assert_ne!(retry.id, first.id);
    assert!(retry.force);
    assert!(
        store
            .complete_creation(
                &run,
                &retry.id,
                CreationOutcome::Succeeded(link(43)),
                at(33),
            )
            .await
            .unwrap()
    );
    assert!(matches!(
        store.request_creation(&run, "model", false, at(34)).await.unwrap(),
        RequestCreation::AlreadyLinked(stored) if stored == link(43)
    ));
}

#[tokio::test]
async fn pending_scan_is_ordered_limited_and_isolated_by_scope() {
    let store = store().await;
    for (project, run, second) in [
        ("pending-a", 10, 4_000_000_000),
        ("pending-b", 10, 4_000_000_001),
    ] {
        let scope = scope(project, run);
        assert!(matches!(
            store
                .request_creation(&scope, "model", false, at(second))
                .await
                .unwrap(),
            RequestCreation::Accepted(_)
        ));
    }
    let pending = store.pending_creations(100).await.unwrap();
    let pending: Vec<_> = pending
        .into_iter()
        .filter(|pending| {
            pending.scope.project_id == "pending-a" || pending.scope.project_id == "pending-b"
        })
        .collect();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0].requested_at, at(4_000_000_000));
    assert_eq!(pending[0].scope.project_id, "pending-a");
    assert_eq!(pending[1].scope.project_id, "pending-b");
    let limited = store.pending_creations(1).await.unwrap();
    assert_eq!(limited.len(), 1);
}

#[test]
fn creation_ids_are_26_character_ulids_with_the_request_timestamp() {
    let id = new_creation_id(at(1_700_000_000));
    assert_eq!(id.len(), 26);
    assert!(
        id.bytes()
            .all(|byte| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&byte))
    );
    let decoded = id.bytes().take(10).fold(0_u64, |value, byte| {
        let digit = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ"
            .iter()
            .position(|candidate| *candidate == byte)
            .unwrap() as u64;
        (value << 5) | digit
    });
    assert_eq!(decoded, 1_700_000_000_000_u64);
}

#[test]
fn non_github_link_urls_have_a_distinct_provider_error() {
    assert!(matches!(
        PullRequestLink::from_github_url("https://gitlab.com/acme/widgets/-/merge_requests/42"),
        Err(LinkUrlError::UnsupportedProvider(_))
    ));
}

#[test]
fn creation_wire_format_omits_absent_result_fields() {
    let pending = PullRequestCreation {
        id: new_creation_id(at(1_700_000_000)),
        status: PullRequestCreationStatus::Pending,
        model: "model-a".to_owned(),
        force: false,
        requested_at: at(1_700_000_000),
        updated_at: at(1_700_000_000),
        pull_request: None,
        error: None,
    };
    let value = serde_json::to_value(&pending).unwrap();
    assert!(value.get("pull_request").is_none());
    assert!(value.get("error").is_none());
    assert_eq!(value["status"], "pending");
    assert!(serde_json::from_value::<PullRequestCreation>(value).is_ok());
    let succeeded = PullRequestCreation {
        pull_request: Some(link(270)),
        status: PullRequestCreationStatus::Succeeded,
        ..pending
    };
    let value = serde_json::to_value(succeeded).unwrap();
    assert!(value.get("pull_request").is_some());
    assert!(value.get("error").is_none());
}

#[test]
fn non_github_link_urls_use_the_upstream_message() {
    let error =
        PullRequestLink::from_github_url("https://gitlab.com/acme/widgets/-/merge_requests/42")
            .unwrap_err();
    assert!(matches!(error, LinkUrlError::UnsupportedProvider(_)));
    assert_eq!(
        error.to_string(),
        "Pull request link must be a GitHub pull request URL like https://github.com/owner/repo/pull/123."
    );
}

#[test]
fn link_wire_format_matches_run_api_and_rejects_legacy_fields() {
    let value = serde_json::to_value(link(270)).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "owner": "example-org",
            "repo": "run_api",
            "number": 270,
            "html_url": "https://github.com/example-org/run_api/pull/270"
        })
    );
    assert!(
        serde_json::from_value::<PullRequestLink>(serde_json::json!({
            "provider": "github",
            "html_url": "https://github.com/example-org/run_api/pull/270",
            "number": 270,
            "owner": "example-org",
            "repo": "run_api"
        }))
        .is_err()
    );
}

#[tokio::test]
async fn merge_intent_is_recorded_once_and_completes_idempotently() {
    let store = store().await;
    let run = scope("merge-project", 41);
    assert_eq!(store.read_merge(&run).await.unwrap(), None);
    let first = store.request_merge(&run, "squash", at(20)).await.unwrap();
    assert_eq!(first.status, MergeStatus::Pending);
    assert_eq!(first.method, "squash");
    let replay = store.request_merge(&run, "rebase", at(21)).await.unwrap();
    assert_eq!(replay, first);
    let item = format!("landing-{}", Uuid::new_v4());
    store.link_replace(&run, &link(941), at(21)).await.unwrap();
    sqlx::query("INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,url,labels,metadata,created_at,updated_at) VALUES ($1,$2,$3,$4,'github','github','pull-request',$4,$5,'[]','{\"factoryAuthored\":true}',now(),now())")
        .bind(Uuid::new_v4()).bind(&run.org_id).bind(&run.project_id).bind(&item).bind(link(941).html_url()).execute(store.pool()).await.unwrap();
    sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,created_by,created_at,updated_at) VALUES ($1,$2,$3,$4,'work','[]','[]','[]',jsonb_build_object('pullRequestRunId',$5::text,'size','M','planType','planned','objectiveId','delivery','keyResultId','latency'),'test',now(),now())")
        .bind(Uuid::new_v4()).bind(&run.org_id).bind(&run.project_id).bind(&item).bind(&run.external_id).execute(store.pool()).await.unwrap();
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,attempt,detail) VALUES ($1,'run_start',now(),$2,$3,$4,$5,'build',1,'{\"tier\":\"base\"}')")
        .bind(format!("start-{item}")).bind(&run.org_id).bind(&run.project_id).bind(&item).bind(&run.external_id).execute(store.pool()).await.unwrap();
    sqlx::query("INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,attempt,outcome,cost_usd) VALUES ($1,'run_end',now(),$2,$3,$4,$5,'build',1,'complete',0.25)")
        .bind(format!("end-{item}")).bind(&run.org_id).bind(&run.project_id).bind(&item).bind(run.run_id.to_string()).execute(store.pool()).await.unwrap();
    store.complete_merge(&run, &"a".repeat(40), at(22)).await.unwrap();
    let landing: (String, i64, f64, bool) = sqlx::query_as("SELECT landing_tier,attempts,cost_usd::float8,costs_complete FROM factory_work_item_landings WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND run_id=$4")
        .bind(&run.org_id).bind(&run.project_id).bind(&item).bind(run.run_id).fetch_one(store.pool()).await.unwrap();
    assert_eq!(landing, ("base".into(), 1, 0.25, true));
    sqlx::query("UPDATE factory_board_items SET board='other', metadata=metadata || '{\"size\":\"L\",\"planType\":\"unplanned\"}'::jsonb WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3")
        .bind(&run.org_id).bind(&run.project_id).bind(&item).execute(store.pool()).await.unwrap();
    store.complete_merge(&run, &"a".repeat(40), at(22)).await.unwrap();
    let dimensions: (String, String, bool) = sqlx::query_as("SELECT lane,size,planned FROM factory_work_item_landings WHERE org_id=$1 AND factory_project_id=$2 AND work_item_id=$3 AND run_id=$4")
        .bind(&run.org_id).bind(&run.project_id).bind(&item).bind(run.run_id).fetch_one(store.pool()).await.unwrap();
    assert_eq!(dimensions, ("work".into(), "M".into(), true));
    let merged = store.read_merge(&run).await.unwrap().unwrap();
    assert_eq!(merged.status, MergeStatus::Merged);
    assert_eq!(merged.error, None);
    assert_eq!(merged.merge_commit_sha.as_deref(), Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    let checks: Vec<String> = sqlx::query_scalar("SELECT check_kind FROM scarlett_post_merge_checks WHERE org_id=$1 AND project_id=$2 AND run_id=$3 AND merge_commit_sha=$4 ORDER BY check_kind")
        .bind(&run.org_id).bind(&run.project_id).bind(run.run_id).bind("a".repeat(40))
        .fetch_all(store.pool()).await.unwrap();
    assert_eq!(checks, vec!["benchmark", "mutation", "specification"]);
    let links: Vec<(Option<String>, Option<String>, Option<String>)> = sqlx::query_as("SELECT work_item_id,objective_id,key_result_id FROM scarlett_post_merge_checks WHERE org_id=$1 AND project_id=$2 AND run_id=$3 ORDER BY check_kind")
        .bind(&run.org_id).bind(&run.project_id).bind(run.run_id).fetch_all(store.pool()).await.unwrap();
    assert_eq!(links, vec![(Some(item.clone()),Some("delivery".into()),Some("latency".into())); 3]);
    assert_eq!(merged.requested_at, at(20));
    assert_eq!(merged.updated_at, at(22));
    let still_merged = store.request_merge(&run, "merge", at(23)).await.unwrap();
    assert_eq!(still_merged.status, MergeStatus::Merged);
    assert_eq!(
        store.read_merge(&scope("merge-project", 42)).await.unwrap(),
        None
    );
}

#[tokio::test]
async fn failed_merge_intent_records_the_error_and_allows_a_retry() {
    let store = store().await;
    let run = scope("merge-project", 43);
    store.request_merge(&run, "merge", at(30)).await.unwrap();
    store
        .fail_merge(&run, "GitHub unavailable", at(31))
        .await
        .unwrap();
    let failed = store.read_merge(&run).await.unwrap().unwrap();
    assert_eq!(failed.status, MergeStatus::Failed);
    assert_eq!(failed.error.as_deref(), Some("GitHub unavailable"));
    let retry = store.request_merge(&run, "merge", at(32)).await.unwrap();
    assert_eq!(retry.status, MergeStatus::Failed);
    store.complete_merge(&run, &"a".repeat(40), at(33)).await.unwrap();
    let merged = store.read_merge(&run).await.unwrap().unwrap();
    assert_eq!(merged.status, MergeStatus::Merged);
    assert_eq!(merged.error, None);
}

#[tokio::test]
async fn merge_intent_rejects_unknown_methods_and_is_run_scoped() {
    let store = store().await;
    let run = scope("merge-project", 44);
    let error = store
        .request_merge(&run, "fastforward", at(40))
        .await
        .unwrap_err();
    assert!(matches!(error, StoreError::InvalidInput(_)));
    assert_eq!(store.read_merge(&run).await.unwrap(), None);
    store.request_merge(&run, "merge", at(41)).await.unwrap();
    assert_eq!(
        store.read_merge(&scope("merge-project", 45)).await.unwrap(),
        None
    );
    assert_eq!(
        store.read_merge(&scope("other-project", 44)).await.unwrap(),
        None
    );
}

#[test]
fn merge_status_wire_format_is_snake_case() {
    assert_eq!(
        serde_json::to_value(MergeStatus::Pending).unwrap(),
        serde_json::json!("pending")
    );
    assert_eq!(
        serde_json::to_value(MergeStatus::Merged).unwrap(),
        serde_json::json!("merged")
    );
    assert_eq!(
        serde_json::to_value(MergeStatus::Failed).unwrap(),
        serde_json::json!("failed")
    );
}
