use super::*;
use ring::hmac;

const PROJECT: &str = "7b100000-0000-4000-8000-000000000001";
const INSTALLATION: &str = "7b100000-0000-4000-8000-000000000002";
const REPOSITORY: &str = "7b100000-0000-4000-8000-000000000003";
const CONNECTION: &str = "7b100000-0000-4000-8000-000000000004";
const PROJECT_REPOSITORY: &str = "7b100000-0000-4000-8000-000000000005";
const SECRET: &str = "native-github-webhook-synthetic-secret";
const REPOSITORY_ID: &str = "9901";
const INSTALLATION_ID: &str = "7101";
const SOURCE_KEY: &str = "github:9901:issue:731";
const DELIVERY_ID: &str = "native-ghdelivery-issue-opened-731";
const MERGED_DELIVERY_ID: &str = "native-ghdelivery-pr-merged-731";
const MERGED_SESSION: &str = "native-ghdelivery-pr-merged-session";

async fn github_router(fx: &Fixture) -> TestResult<Router> {
    crate::units::intake_init::ensure_schema(&fx.pool)
        .await
        .map_err(|error| format!("failed to initialize intake schema: {error}"))?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.integrations = &["github"];
    storage.native_features = true;
    storage.github_configured = true;
    storage.github_webhook_secret = SECRET.to_owned();
    let pool = storage.pool.clone();
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'GitHub signed intake', now(), now())",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    crate::units::intake_registry::seed_new_project(&pool, "local", PROJECT).await?;
    crate::units::intake_bootstrap::ensure(&pool, "local", PROJECT).await?;
    sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) \
         VALUES ($1::uuid, 'github', 'local', 'local', $2, 'octo', 'Organization', '{}'::jsonb, now())",
    )
    .bind(INSTALLATION)
    .bind(INSTALLATION_ID)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_repositories \
         (id, installation_id, external_id, slug, provider_metadata, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, 'octo/repo', '{}'::jsonb, now(), now())",
    )
    .bind(REPOSITORY)
    .bind(INSTALLATION)
    .bind(REPOSITORY_ID)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2, 'github', $3, 'local', now())",
    )
    .bind(CONNECTION)
    .bind(PROJECT)
    .bind(INSTALLATION)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id, connection_id, repository_id, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3, now(), now())",
    )
    .bind(PROJECT_REPOSITORY)
    .bind(CONNECTION)
    .bind(REPOSITORY)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_org_settings (id, org_id, config, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'local', $1::jsonb, now(), now()) \
         ON CONFLICT (org_id) DO UPDATE SET config=EXCLUDED.config, updated_at=EXCLUDED.updated_at",
    )
    .bind(json!({"github":{"enabled":true,"sourceIds":["octo/repo"]}}).to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO intake_source_subscriptions \
         (id, org_id, integration_id, source_id, factory_project_id, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'local', 'github', 'octo/repo', $1, now(), now())",
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    Ok(crate::units::test_app(storage))
}

fn signature(body: &[u8]) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA256, SECRET.as_bytes());
    let digest = hmac::sign(&key, body);
    let encoded = digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("sha256={encoded}")
}

async fn deliver(router: &Router, delivery: &str, body: &[u8]) -> TestResult<(StatusCode, Value)> {
    deliver_event(router, "issues", delivery, body, signature(body)).await
}

async fn deliver_event(
    router: &Router,
    event: &str,
    delivery: &str,
    body: &[u8],
    signed: String,
) -> TestResult<(StatusCode, Value)> {
    let request = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/web/github/webhook")
        .header(axum::http::header::HOST, "localhost")
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .header("x-github-event", event)
        .header("x-github-delivery", delivery)
        .header("x-hub-signature-256", signed)
        .body(axum::body::Body::from(body.to_vec()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn signed_push_without_build_support_is_ignored_without_filing_work() -> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    let body = serde_json::to_vec(&json!({
        "installation":{"id":7101},"sender":{"login":"reporter"},
        "repository":{"id":9901,"full_name":"octo/repo","default_branch":"main"},
        "ref":"refs/heads/main"
    }))?;
    let bad = deliver_event(&router, "push", "bad-push", &body, signature(b"other")).await?;
    assert_eq!(bad.0, StatusCode::UNAUTHORIZED);
    for _ in 0..2 {
        let reply = deliver_event(&router, "push", "push-1", &body, signature(&body)).await?;
        assert_eq!(
            reply,
            (StatusCode::ACCEPTED, json!({"ok":true,"ignored":true}))
        );
    }
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_rule_ingress WHERE factory_project_id=$1),
                (SELECT count(*) FROM factory_work_items WHERE factory_project_id=$1)",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(counts, (0, 0));
    Ok(())
}

fn issue_opened_body() -> TestResult<Vec<u8>> {
    Ok(serde_json::to_vec(&json!({
        "action":"opened",
        "installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"reporter","type":"User"},
        "issue":{
            "number":731,
            "title":"Persist this signed issue",
            "body":"An issue selected for native work intake.",
            "state":"open",
            "html_url":"https://github.com/octo/repo/issues/731",
            "created_at":"2026-12-17T12:00:00Z",
            "user":{"login":"alice"},
            "assignees":[{"login":"bob"}],
            "labels":[{"name":"bug","color":"d73a4a"}]
        }
    }))?)
}

#[tokio::test]
async fn configured_signed_github_issue_delivery_is_filed_once_and_bad_json_is_rejected()
-> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    let body = issue_opened_body()?;
    let (status, invalid_signature) = deliver_event(
        &router,
        "issues",
        "native-ghdelivery-invalid-signature",
        &body,
        "sha256=0000000000000000000000000000000000000000000000000000000000000000".to_owned(),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{invalid_signature}");
    assert_eq!(invalid_signature["error"], "unauthorized");

    let duplicate_signature = Request::builder().method(Method::POST).uri("/web/github/webhook")
        .header("x-github-event", "issues").header("x-github-delivery", "duplicate-signature")
        .header("x-hub-signature-256", signature(&body)).header("x-hub-signature-256", signature(&body))
        .body(Body::from(body.clone()))?;
    assert_eq!(router.clone().oneshot(duplicate_signature).await?.status(), StatusCode::UNAUTHORIZED);

    let (status, malformed) = deliver(&router, "native-ghdelivery-malformed", b"{not json").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed}");
    assert_eq!(malformed["error"], "bad_request");
    assert_eq!(malformed["message"], "Malformed JSON payload");

    let (first, replay) = tokio::join!(
        deliver(&router, DELIVERY_ID, &body),
        deliver(&router, DELIVERY_ID, &body)
    );
    let (status, first) = first?;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    assert_eq!(first["ok"], true);
    let (status, replay) = replay?;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    assert_eq!(replay["ok"], true);

    let decision_attempt_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_ingress \
         WHERE org_id='local' AND factory_project_id=$1 AND identity=$2 AND result->>'status'='accepted' \
           AND result->'decisions'->0->>'sourceKey'=$3",
    )
    .bind(PROJECT)
    .bind(format!("{INSTALLATION_ID}:{DELIVERY_ID}"))
    .bind(SOURCE_KEY)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(decision_attempt_count, 1);

    let source: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object(\
            'title', w.title, 'sourceKey', s.source_key, 'externalId', s.external_id,\
            'stage', b.stages->>0, 'board', b.board, 'metadata', b.metadata,\
            'providerMetadata', s.metadata, 'labels', s.labels, 'author', s.author\
         ) FROM factory_work_item_sources s \
         JOIN factory_work_items w ON w.org_id=s.org_id AND w.factory_project_id=s.factory_project_id \
            AND w.id::text=s.work_item_id \
         JOIN factory_board_items b ON b.org_id=s.org_id AND b.factory_project_id=s.factory_project_id \
            AND b.work_item_id=s.work_item_id \
         WHERE s.org_id='local' AND s.factory_project_id=$1 AND s.source_key='github:issue:github:9901:issue:731'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source["title"], "Persist this signed issue");
    assert_eq!(source["sourceKey"], "github:issue:github:9901:issue:731");
    assert_eq!(source["externalId"], "issue:github:9901:issue:731");
    assert_eq!(source["board"], "work");
    assert_eq!(source["stage"], "intake");
    assert_eq!(source["providerMetadata"]["githubRepositoryId"], 9901);
    assert_eq!(source["providerMetadata"]["githubIssueNumber"], 731);
    assert_eq!(source["metadata"]["authorTrusted"], false);
    assert_eq!(source["metadata"]["flowItem"], "triage");
    assert_eq!(source["metadata"]["planType"], "unplanned");
    assert_eq!(source["author"], "alice");
    assert_eq!(source["metadata"]["autoStartCandidate"], false);
    let actor:Value=sqlx::query_scalar("SELECT actor FROM factory_deferred_decisions WHERE factory_project_id=$1 AND idempotency_key=$2").bind(PROJECT).bind(format!("{INSTALLATION_ID}:{DELIVERY_ID}:issue-intake")).fetch_one(&fx.pool).await?;
    assert_eq!(
        actor,
        json!({"type":"github","login":"reporter","trusted":false,"factoryAuthored":false,"human":true})
    );
    assert_eq!(source["labels"], json!(["bug"]));

    let source_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_work_item_sources \
         WHERE org_id='local' AND factory_project_id=$1 AND source_key='github:issue:github:9901:issue:731'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source_count, 1);
    let ingress_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_ingress \
         WHERE org_id='local' AND factory_project_id=$1 AND identity=$2",
    )
    .bind(PROJECT)
    .bind(format!("{INSTALLATION_ID}:{DELIVERY_ID}"))
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(ingress_count, 1);
    let decision_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions \
         WHERE org_id='local' AND factory_project_id=$1 AND idempotency_key=$2 AND outcome='placed'",
    )
    .bind(PROJECT)
    .bind(format!("{INSTALLATION_ID}:{DELIVERY_ID}:issue-intake"))
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(decision_count, 1);
    Ok(())
}

#[tokio::test]
async fn merged_pull_request_delivery_tolerates_older_plaintext_and_deduplicates_replay()
-> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    let target_key = scarlett_core::contracts::github_subscription_keys::change_request_target_key(
        INSTALLATION_ID,
        REPOSITORY_ID,
        "731",
    );
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at) \
         VALUES ('7b500000-0000-4000-8000-000000000001', $1, $2, $3, 'local', 'local', 'feature/731', 'main', 'PR 731 session', 'private', now(), now())",
    )
    .bind(MERGED_SESSION)
    .bind(PROJECT_REPOSITORY)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, metadata, "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
           VALUES ($1, 'local', 'PR 731 thread', '{}'::jsonb, now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"#,
    )
    .bind(MERGED_SESSION)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO integration_subscriptions \
         (id, integration_id, org_id, target_key, session_id, resource_id, thread_id, status, data, created_at, updated_at) \
         VALUES ('7b600000-0000-4000-8000-000000000001', 'github', 'local', $1, $2, 'local', $2, 'open', $3::jsonb, now(), now())",
    )
    .bind(target_key)
    .bind(MERGED_SESSION)
    .bind(json!({
        "installationExternalId": INSTALLATION_ID,
        "projectRepositoryId": PROJECT_REPOSITORY,
        "repositoryExternalId": REPOSITORY_ID,
        "repositorySlug": "octo/repo",
        "changeRequestId": "731",
        "ownerId": "local",
        "source": "factory-pr-create"
    }).to_string())
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_messages (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
           VALUES ('7b700000-0000-4000-8000-000000000001', $1, 'legacy assistant plaintext', 'assistant', 'text', now() AT TIME ZONE 'UTC', now(), 'local')"#,
    )
    .bind(MERGED_SESSION)
    .execute(&fx.pool)
    .await?;

    let body = serde_json::to_vec(&json!({
        "action":"closed",
        "installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "pull_request":{"number":731,"merged":true,"draft":false}
    }))?;
    for attempt in 1..=2 {
        let (status, reply) = deliver_event(
            &router,
            "pull_request",
            MERGED_DELIVERY_ID,
            &body,
            signature(&body),
        )
        .await?;
        assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
        assert_eq!(reply["ok"], true);
        let subscription_status: String = sqlx::query_scalar(
            "SELECT status FROM integration_subscriptions WHERE id='7b600000-0000-4000-8000-000000000001'",
        )
        .fetch_one(&fx.pool)
        .await?;
        assert_eq!(subscription_status, "merged", "attempt {attempt}: {reply}");
        assert_eq!(reply["ignored"], true, "attempt {attempt}: {reply}");
    }
    let older_data: String = sqlx::query_scalar(
        "SELECT content FROM scarlett_messages WHERE id='7b700000-0000-4000-8000-000000000001'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(older_data, "legacy assistant plaintext");
    let announcements: Vec<String> = sqlx::query_scalar(
        r#"SELECT content FROM scarlett_messages WHERE thread_id=$1 AND "resourceId"='local' AND role='assistant' AND public.scarlett_message_metadata(content::text) ->> 'deliveryId'=$2"#,
    )
    .bind(MERGED_SESSION)
    .bind(MERGED_DELIVERY_ID)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(announcements.len(), 1);
    let announcement: Value = serde_json::from_str(&announcements[0])?;
    assert_eq!(announcement["content"], "Pull request #731 was merged.");
    assert_eq!(announcement["metadata"]["deliveryId"], MERGED_DELIVERY_ID);
    assert_eq!(announcement["metadata"]["kind"], "pull-request-merged");
    Ok(())
}

#[tokio::test]
async fn unmatched_github_issue_waits_for_routing_and_an_unbound_repository_is_ignored()
-> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    sqlx::query("UPDATE factory_intake_routes SET enabled=false WHERE factory_project_id=$1")
        .bind(PROJECT)
        .execute(&fx.pool)
        .await?;
    let body = issue_opened_body()?;
    for _ in 0..2 {
        let (status, reply) = deliver(&router, DELIVERY_ID, &body).await?;
        assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    }
    let pending:Vec<Value>=sqlx::query_scalar("SELECT arrival FROM factory_intake_decisions WHERE factory_project_id=$1 AND outcome='not_routed' AND resolved_at IS NULL").bind(PROJECT).fetch_all(&fx.pool).await?;
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["sourceKey"], SOURCE_KEY);
    assert_eq!(pending[0]["metadata"]["author"], "alice");
    sqlx::query("DELETE FROM intake_source_subscriptions WHERE factory_project_id=$1")
        .bind(PROJECT)
        .execute(&fx.pool)
        .await?;
    let (status, reply) = deliver(&router, "unbound-delivery", &body).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    assert_eq!(reply["ignored"], true);
    let rows:(i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM factory_rule_ingress WHERE factory_project_id=$1),(SELECT count(*) FROM factory_work_items WHERE factory_project_id=$1)").bind(PROJECT).fetch_one(&fx.pool).await?;
    assert_eq!(rows, (1, 0));
    Ok(())
}

async fn insert_card(fx: &Fixture, work_id: &str, board_id: &str, open_number: u64) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at) \
         VALUES ($1::uuid,'local',$2,'Card',1,now(),now())",
    )
    .bind(work_id)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) \
         VALUES ($1::uuid,'local',$2,$3,'work','[\"intake\"]'::jsonb,'[]'::jsonb,'{}'::jsonb,$4::jsonb,1,'local',now(),now(),now())",
    )
    .bind(board_id)
    .bind(PROJECT)
    .bind(work_id)
    .bind(json!({"openPullRequestNumber":open_number}).to_string())
    .execute(&fx.pool)
    .await?;
    Ok(())
}

async fn insert_attached_source(
    fx: &Fixture,
    work_id: &str,
    source_id: &str,
    number: u64,
    state: &str,
    merged: bool,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,key,state,labels,author,metadata,role,revision,created_at,updated_at) \
         VALUES ($1::uuid,'local',$2,$3,'github','github','pull-request',$4,$4,$5,$6,$7,'[]'::jsonb,'alice',$8::jsonb,'attached',1,now(),now())",
    )
    .bind(source_id)
    .bind(PROJECT)
    .bind(work_id)
    .bind(format!("pull-request:github:9901:pull-request:{number}"))
    .bind(format!("https://github.com/octo/repo/pull/{number}"))
    .bind(format!("#{number}"))
    .bind(state)
    .bind(json!({"githubRepositoryId":9901,"githubPullRequestNumber":number,"state":state,"merged":merged,"draft":false}).to_string())
    .execute(&fx.pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn replaced_pull_request_close_updates_card_only_for_its_own_pull_request() -> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    insert_card(
        &fx,
        "7b200000-0000-4000-8000-000000000001",
        "7b300000-0000-4000-8000-000000000001",
        815,
    )
    .await?;
    insert_attached_source(
        &fx,
        "7b200000-0000-4000-8000-000000000001",
        "7b400000-0000-4000-8000-000000000001",
        812,
        "closed",
        false,
    )
    .await?;
    insert_attached_source(
        &fx,
        "7b200000-0000-4000-8000-000000000001",
        "7b400000-0000-4000-8000-000000000002",
        815,
        "open",
        false,
    )
    .await?;
    let merged = serde_json::to_vec(&json!({
        "action":"closed","installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "pull_request":{"number":815,"merged":true,"draft":false}
    }))?;
    let (status, body) = deliver_event(
        &router,
        "pull_request",
        "merge-815",
        &merged,
        signature(&merged),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let new_source: (String, Value) = sqlx::query_as(
        "SELECT state,metadata FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000002'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(new_source.0, "merged");
    assert_eq!(new_source.1["merged"], true);
    let old_source: (String, Value, i32) = sqlx::query_as(
        "SELECT state,metadata,revision FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000001'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(old_source.0, "closed");
    assert_eq!(old_source.1["merged"], false);
    assert_eq!(old_source.2, 1);
    let closed_old = serde_json::to_vec(&json!({
        "action":"closed","installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "pull_request":{"number":812,"merged":false,"draft":false}
    }))?;
    let (status, body) = deliver_event(
        &router,
        "pull_request",
        "close-812",
        &closed_old,
        signature(&closed_old),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let new_after_old_close: (String, i32) = sqlx::query_as(
        "SELECT state,revision FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000002'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(new_after_old_close, ("merged".to_owned(), 2));
    Ok(())
}

#[tokio::test]
async fn github_pull_request_own_card_closes_replays_and_reopens() -> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    sqlx::query(
        "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at) \
         VALUES ('7b200000-0000-4000-8000-000000000001','local',$1,'PR 812',1,now(),now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) \
         VALUES ('7b300000-0000-4000-8000-000000000001','local',$1,'7b200000-0000-4000-8000-000000000001','work','[\"intake\"]'::jsonb,'[]'::jsonb,'{}'::jsonb,'{}'::jsonb,1,'local',now(),now(),now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,key,state,labels,author,metadata,role,revision,created_at,updated_at) \
         VALUES ('7b400000-0000-4000-8000-000000000001','local',$1,'7b200000-0000-4000-8000-000000000001','github','github','pull-request','pull-request:github:9901:pull-request:812','github:pull-request:github:9901:pull-request:812','https://github.com/octo/repo/pull/812','#812','open','[]'::jsonb,'alice','{\"githubRepositoryId\":9901,\"githubPullRequestNumber\":812,\"state\":\"open\",\"merged\":false,\"draft\":false}'::jsonb,'origin',1,now(),now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    let closed = serde_json::to_vec(&json!({
        "action":"closed","installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "pull_request":{"number":812,"merged":true,"draft":false}
    }))?;
    let (status, body) = deliver_event(
        &router,
        "pull_request",
        "close-812",
        &closed,
        signature(&closed),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let source: (String, Value, i32) = sqlx::query_as(
        "SELECT state,metadata,revision FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000001'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source.0, "merged");
    assert_eq!(source.1["state"], "closed");
    assert_eq!(source.1["merged"], true);
    assert_eq!(source.2, 2);
    let (status, replay) = deliver_event(
        &router,
        "pull_request",
        "close-812",
        &closed,
        signature(&closed),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    let replay_revision: i32 = sqlx::query_scalar(
        "SELECT revision FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000001'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(replay_revision, source.2);

    let reopened = serde_json::to_vec(&json!({
        "action":"reopened","installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "pull_request":{"number":812,"merged":false,"draft":true}
    }))?;
    let (status, body) = deliver_event(
        &router,
        "pull_request",
        "reopen-812",
        &reopened,
        signature(&reopened),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let source: (String, Value, i32) = sqlx::query_as(
        "SELECT state,metadata,revision FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000001'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source.0, "open");
    assert_eq!(source.1["state"], "open");
    assert_eq!(source.1["merged"], false);
    assert_eq!(source.1["draft"], true);
    assert_eq!(source.2, 3);
    let replay = deliver_event(
        &router,
        "pull_request",
        "close-812",
        &closed,
        signature(&closed),
    )
    .await?;
    assert_eq!(replay.0, StatusCode::ACCEPTED);
    let mut other: Value = serde_json::from_slice(&closed)?;
    other["repository"]["id"] = json!(9902);
    other["repository"]["full_name"] = json!("octo/other");
    let other = serde_json::to_vec(&other)?;
    let unrelated = deliver_event(
        &router,
        "pull_request",
        "other-812",
        &other,
        signature(&other),
    )
    .await?;
    assert_eq!(unrelated.0, StatusCode::ACCEPTED);
    let persisted: (String, i32) = sqlx::query_as(
        "SELECT state,revision FROM factory_work_item_sources WHERE id='7b400000-0000-4000-8000-000000000001'",
    ).fetch_one(&fx.pool).await?;
    assert_eq!(persisted, ("open".to_owned(), 3));
    Ok(())
}

async fn insert_origin_card(
    fx: &Fixture,
    work_id: &str,
    board_id: &str,
    sources: &[(&str, &str)],
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,revision,created_at,updated_at) \
         VALUES ($1::uuid,'local',$2,'Card',1,now(),now())",
    )
    .bind(work_id)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,metadata,revision,created_by,created_at,updated_at,changed_at) \
         VALUES ($1::uuid,'local',$2,$3,'work','[\"intake\"]'::jsonb,'[]'::jsonb,'{}'::jsonb,'{}'::jsonb,1,'local',now(),now(),now())",
    )
    .bind(board_id)
    .bind(PROJECT)
    .bind(work_id)
    .execute(&fx.pool)
    .await?;
    for (source_id, external_id) in sources {
        sqlx::query(
            "INSERT INTO factory_work_item_sources (id,org_id,factory_project_id,work_item_id,provider,integration_id,source_type,external_id,source_key,url,key,state,labels,author,metadata,role,revision,created_at,updated_at) \
             VALUES ($1::uuid,'local',$2,$3,'github','github','pull-request',$4,$4,'https://github.com/octo/repo/pull/812','#812','open','[]'::jsonb,'alice',$5::jsonb,'origin',1,now(),now())",
        )
        .bind(source_id)
        .bind(PROJECT)
        .bind(work_id)
        .bind(external_id)
        .bind(json!({"githubRepositoryId":9901,"githubPullRequestNumber":812,"state":"open","merged":false,"draft":false}).to_string())
        .execute(&fx.pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn pull_request_close_updates_every_source_spelling_on_a_card() -> TestResult {
    let fx = fixture().await?;
    let router = github_router(&fx).await?;
    insert_origin_card(
        &fx,
        "7b200000-0000-4000-8000-000000000001",
        "7b300000-0000-4000-8000-000000000001",
        &[
            (
                "7b400000-0000-4000-8000-000000000001",
                "pull-request:github:9901:pull-request:812",
            ),
            ("7b400000-0000-4000-8000-000000000002", "github-pr:812"),
        ],
    )
    .await?;
    let body = serde_json::to_vec(&json!({
        "action":"closed","installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "pull_request":{"number":812,"merged":true,"draft":false}
    }))?;
    let (status, reply) = deliver_event(
        &router,
        "pull_request",
        "close-shared-812",
        &body,
        signature(&body),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let states: Vec<String> = sqlx::query_scalar(
        "SELECT state FROM factory_work_item_sources WHERE factory_project_id=$1 ORDER BY id",
    )
    .bind(PROJECT)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(states, vec!["merged".to_owned(), "merged".to_owned()]);
    Ok(())
}
