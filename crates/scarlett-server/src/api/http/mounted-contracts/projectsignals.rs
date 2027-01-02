use super::*;

const PROJECT: &str = "a7100000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "a7100000-0000-4000-8000-000000000002";
const FOREIGN_PROJECT: &str = "a7100000-0000-4000-8000-000000000003";
const INSTALLATION: &str = "b7100000-0000-4000-8000-000000000001";
const REPOSITORY: &str = "c7100000-0000-4000-8000-000000000001";
const CONNECTION: &str = "d7100000-0000-4000-8000-000000000001";
const PROJECT_REPOSITORY: &str = "e7100000-0000-4000-8000-000000000001";
const WORK_ITEM: &str = "f7100000-0000-4000-8000-000000000001";
const BOARD_ITEM: &str = "f7100000-0000-4000-8000-000000000002";
const HUMAN_EVENT: &str = "a7200000-0000-4000-8000-000000000001";
const SIGNAL_DECISION_ID: &str = "a7300000-0000-4000-8000-000000000001";
const SESSION_ID: &str = "project-signal-session";
const THREAD_ID: &str = "project-signal-thread";

#[tokio::test]
async fn benchmark_reports_are_immutable_and_project_scoped() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &["github"]);
    seed_project_signals(&fx.pool).await?;
    let arm = json!({
        "environment": {"version":"v1", "tools":"cargo", "hardware":"CPU", "energy_accounting":"metered"},
        "audit": {"local_compute_microusd":null,"escaped_defects":0,"rollbacks":0,"intervention_minutes":5},
        "accepted":["repair"],"weight":3,"manual":0,"autonomous":1,"unknown_origin":0,
        "unresolved":0,"unresolved_costs":1,"settled_provider_microusd":12,"compute_microusd":null,
        "elapsed_hours":0.5,"outcomes_per_dollar":null,"integrations_per_hour":2.0
    });
    let comparison = json!({"status":"indeterminate","reason":"missing local cost"});
    for (org, project, trial) in [("local", PROJECT, "visible"), ("local", OTHER_PROJECT, "neighbor"),
        ("other-org", PROJECT, "other-organization")] {
        let plan = json!({"manifest":{"org_id":org,"candidate_project":project,"trial_id":trial}});
        sqlx::query("INSERT INTO public.factory_benchmark_plans
            (org_id,project_id,trial_id,frozen_at,observation_start,observation_end,plan)
            VALUES ($1,$2,$3,'2025-12-01','2026-01-01','2026-01-02',$4)")
            .bind(org).bind(project).bind(trial).bind(plan).execute(&fx.pool).await?;
        let report = json!({"trial_id":trial,"mode":"live_receipts","start":"2026-01-01","end":"2026-01-02",
            "mix":{"defect":1},"conventional":arm,"release":arm,"candidate":arm,
            "versus_conventional":comparison,"versus_release":comparison});
        sqlx::query("INSERT INTO public.factory_benchmark_reports
            (org_id,project_id,trial_id,report,evidence) VALUES ($1,$2,$3,$4,'{}')")
            .bind(org).bind(project).bind(trial).bind(report).execute(&fx.pool).await?;
    }
    for table in ["factory_benchmark_plans", "factory_benchmark_reports"] {
        let sql = format!("DELETE FROM public.{table} WHERE org_id='local' AND project_id=$1 AND trial_id='visible'");
        let result = sqlx::query(&sql).bind(PROJECT).execute(&fx.pool).await;
        assert!(matches!(result, Err(sqlx::Error::Database(e)) if e.code().as_deref() == Some("23514")));
    }
    let uri = format!("/web/factory/projects/{PROJECT}/metrics?view=benchmarks");
    let (status, body) = send(&router, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let page: scarlett_core::benchmark::Reports = serde_json::from_value(body)?;
    let [report] = page.benchmarks.as_slice() else { return Err("unexpected report scope".into()); };
    assert_eq!(report.trial_id, "visible");
    assert_eq!(report.candidate.outcomes_per_dollar, None);
    assert_eq!(report.candidate.integrations_per_hour, 2.0);
    let other = crate::units::contract::principal::ApiPrincipal::operator(Some(OTHER_PROJECT.parse()?), "local".into());
    let request = Request::builder().method(Method::GET).uri(&uri)
        .header("host", "localhost").header("origin", "http://localhost")
        .extension(other).body(Body::empty())?;
    let response = tower::ServiceExt::oneshot(router, request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn project_event_feed_preserves_attribution_and_scope() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &["github"]);
    scarlett_runtime::events::ensure_schema(&fx.pool).await?;
    seed_project_signals(&fx.pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, model, detail) VALUES ('event-feed-start', 'run_start', now(), 'local', $1, 'item', 'event-feed-run', 'build', 1, 'model-a', '{\"tier\":\"fast\",\"lane\":\"feature\"}')")
        .bind(PROJECT).execute(&fx.pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, outcome, failure_class, tokens, cost_usd, detail) VALUES ('event-feed-end', 'run_end', now(), 'local', $1, 'item', 'event-feed-run', 'build', 1, 'error', 'wrong_route', 42, 1.25, '{\"gpuCost\":0.5,\"reason\":\"capacity\"}')")
        .bind(PROJECT).execute(&fx.pool).await?;
    sqlx::query("INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, detail) VALUES ('event-feed-other', 'run_start', now(), 'local', $1, 'other', 'other-run', 'build', 1, '{}')")
        .bind(OTHER_PROJECT).execute(&fx.pool).await?;
    let uri = format!("/web/factory/projects/{PROJECT}/events");
    let foreign = crate::units::contract::principal::ApiPrincipal::new(
        "foreign", "user", vec![PROJECT.parse()?], None,
        crate::units::contract::principal::PrincipalKind::Operator,
    );
    let request = axum::http::Request::builder().method(Method::GET).uri(&uri)
        .header("host", "localhost").header("origin", "http://localhost")
        .extension(foreign).body(axum::body::Body::empty())?;
    let response = tower::ServiceExt::oneshot(router.clone(), request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let (status, body) = send(&router, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let events = body["events"].as_array().unwrap();
    let end = events.iter().find(|event| event["kind"] == "run_end").unwrap();
    assert_eq!(end["workItemId"], "item");
    assert_eq!(end["station"], "build");
    assert_eq!(end["tier"], "fast");
    assert_eq!(end["lane"], "feature");
    assert_eq!(end["model"], "model-a");
    assert_eq!(end["failureCause"], "wrong_route");
    assert_eq!(end["tokens"], 42);
    assert_eq!(end["costUsd"], 1.25);
    assert_eq!(end["gpuCost"], 0.5);
    assert_eq!(end["detail"]["reason"], "capacity");
    assert!(!events.iter().any(|event| event["workItemId"] == "other"));
    let id = end["id"].as_i64().unwrap();
    let (status, next) = send(&router, Method::GET, &format!("{uri}?after={id}"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(next["events"].as_array().unwrap().is_empty());
    let (status, _) = send(&router, Method::GET, &format!("/web/factory/projects/{FOREIGN_PROJECT}/events"), None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn metrics_accept_missing_human_card_stages_and_history() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &["github"]);
    scarlett_runtime::events::ensure_schema(&fx.pool).await?;
    seed_project_signals(&fx.pool).await?;
    let uri = format!("/web/factory/projects/{PROJECT}/metrics?from=2026-01-01&to=2026-01-31");
    sqlx::query("UPDATE factory_board_items SET stages = 'null'::jsonb WHERE org_id = 'local' AND factory_project_id = $1 AND id = 'f7100000-0000-4000-8000-000000000096'::uuid")
        .bind(PROJECT)
        .execute(&fx.pool)
        .await?;
    let (status, metrics) = send(&router, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{metrics}");
    assert_eq!(metrics["metrics"]["leadTime"], json!({"samples": 2, "medianMs": 172_800_000, "p90Ms": 432_000_000}));

    sqlx::query("UPDATE factory_board_items SET stage_history = 'null'::jsonb WHERE org_id = 'local' AND factory_project_id = $1 AND id = 'f7100000-0000-4000-8000-000000000096'::uuid")
        .bind(PROJECT)
        .execute(&fx.pool)
        .await?;
    let (status, metrics) = send(&router, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{metrics}");
    assert_eq!(metrics["metrics"]["leadTime"], json!({"samples": 1, "medianMs": 432_000_000, "p90Ms": 432_000_000}));
    assert_eq!(metrics["metrics"]["wipTotal"], 1);
    Ok(())
}

#[tokio::test]
async fn project_signal_routes_return_scoped_seeded_data() -> TestResult {
    let fx = fixture().await?;
    let router = integration_router(&fx, &["github"]);
    scarlett_runtime::events::ensure_schema(&fx.pool).await?;
    seed_project_signals(&fx.pool).await?;

    let (status, audit) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/audit"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{audit}");
    assert_eq!(audit["events"].as_array().map(Vec::len), Some(1));
    assert_eq!(audit["events"][0]["id"], HUMAN_EVENT);
    assert_eq!(audit["events"][0]["action"], "factory.board.created");
    assert_eq!(audit["events"][0]["targets"][0]["id"], "visible-board");
    assert_eq!(audit["actors"]["signal-human"]["name"], "Signal Human");

    let (status, metrics) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/metrics?from=2026-01-01&to=2026-01-31"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{metrics}");
    assert_eq!(metrics["metrics"]["daysCovered"], 29);
    assert_eq!(metrics["metrics"]["throughput"][0]["date"], "2026-01-03");
    assert_eq!(
        metrics["metrics"]["throughput"]
            .as_array()
            .unwrap()
            .iter()
            .find(|day| day["date"] == "2026-01-06")
            .unwrap()["count"],
        1
    );
    assert_eq!(
        metrics["metrics"]["leadTime"],
        json!({"samples": 2, "medianMs": 172_800_000, "p90Ms": 432_000_000})
    );
    assert_eq!(metrics["metrics"]["wipTotal"], 1);
    assert_eq!(
        metrics["metrics"]["sourceMix"],
        json!([{"source":"manual","count":1}])
    );

    for (project, expected) in [
        (PROJECT, StatusCode::OK),
        (FOREIGN_PROJECT, StatusCode::NOT_FOUND),
    ] {
        let uri = format!("/web/factory/projects/{project}/goals");
        let (status, goals) = send(&router, Method::GET, &uri, None).await?;
        assert_eq!(status, expected, "{goals}");
        if status == StatusCode::OK {
            assert_eq!(goals, json!({"goals": []}));
        }
    }

    for (query, expected) in [
        ("", StatusCode::OK),
        ("?date=2026-01-07", StatusCode::OK),
        ("?date=9999-01-01", StatusCode::BAD_REQUEST),
        ("?date=yesterday", StatusCode::BAD_REQUEST),
    ] {
        let uri = format!("/web/factory/projects/{PROJECT}/daily{query}");
        let (status, daily) = send(&router, Method::GET, &uri, None).await?;
        assert_eq!(status, expected, "{query}: {daily}");
        if query.ends_with("01-07") {
            assert_eq!(daily["date"], "2026-01-07");
            assert_eq!(daily["weeklyConstraint"]["board"], "work");
            assert_eq!(daily["weeklyConstraint"]["phase"], "planning");
            assert!(
                daily["weeklyConstraint"]["weeks"][0]["waitMs"]
                    .as_i64()
                    .is_some_and(|wait| wait > 0)
            );
        }
    }
    let uri = format!("/web/factory/projects/{FOREIGN_PROJECT}/daily");
    let (status, daily) = send(&router, Method::GET, &uri, None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{daily}");

    let (status, thresholds) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/health/thresholds"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{thresholds}");
    assert_eq!(thresholds, json!({"thresholds":[30,120,3600]}));

    let (status, rows) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/session-rows"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{rows}");
    let listed_rows = rows["groups"]
        .as_array()
        .expect("session rows groups")
        .iter()
        .filter_map(|group| group["rows"].as_array())
        .flatten()
        .collect::<Vec<_>>();
    assert_eq!(listed_rows.len(), 1);
    let session_row = listed_rows
        .iter()
        .find(|row| row["session"]["sessionId"] == SESSION_ID)
        .expect("visible project session row");
    assert_eq!(session_row["session"]["title"], "Visible project session");
    assert_eq!(session_row["card"]["id"], BOARD_ITEM);
    assert_eq!(session_row["threadId"], THREAD_ID);
    assert!(
        listed_rows
            .iter()
            .all(|row| row["session"]["sessionId"] != "other-project-session")
    );
    assert!(
        listed_rows
            .iter()
            .all(|row| row["session"]["sessionId"] != "private-peer-session")
    );

    let (status, sessions) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/sessions"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{sessions}");
    let sessions = sessions["sessions"].as_array().expect("project sessions");
    assert_eq!(sessions.len(), 1);
    let visible = sessions
        .iter()
        .find(|session| session["sessionId"] == SESSION_ID)
        .expect("visible session");
    assert_eq!(visible["projectRepositoryId"], PROJECT_REPOSITORY);
    assert_eq!(visible["title"], "Visible project session");
    assert!(
        sessions
            .iter()
            .all(|session| session["sessionId"] != "other-project-session")
    );
    assert!(
        sessions
            .iter()
            .all(|session| session["sessionId"] != "private-peer-session")
    );

    let (status, uppercase_sessions) = send(
        &router,
        Method::GET,
        "/web/factory/projects/A7100000-0000-4000-8000-000000000001/sessions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{uppercase_sessions}");
    let uppercase_sessions = uppercase_sessions["sessions"]
        .as_array()
        .expect("uppercase project sessions");
    assert_eq!(uppercase_sessions.len(), 1);
    assert_eq!(uppercase_sessions[0]["sessionId"], SESSION_ID);
    assert_eq!(
        uppercase_sessions[0]["projectRepositoryId"],
        PROJECT_REPOSITORY
    );
    assert_eq!(uppercase_sessions[0]["title"], "Visible project session");
    assert!(
        uppercase_sessions
            .iter()
            .all(|session| session["sessionId"] != "other-project-session")
    );
    assert!(
        uppercase_sessions
            .iter()
            .all(|session| session["sessionId"] != "private-peer-session")
    );

    let (status, response) = send(
        &router,
        Method::GET,
        "/web/factory/projects/A7100000-0000-4000-8000-000000000003/sessions",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{response}");
    assert_eq!(response, json!({"error": "Factory not found"}));

    let (status, activity) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/session-activity"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activity}");
    assert_eq!(activity["cards"]["waiting"], 1);
    assert_eq!(activity["cards"]["working"], 0);
    assert_eq!(activity["cardStatuses"][BOARD_ITEM], "waiting");
    assert_eq!(activity["runningSessionIds"], json!([]));
    assert_eq!(activity["parkedSessionIds"], json!([]));
    Ok(())
}

async fn seed_project_signals(pool: &sqlx::PgPool) -> TestResult {
    for (id, name, org) in [
        (PROJECT, "Signal project", "local"),
        (OTHER_PROJECT, "Other project", "local"),
        (FOREIGN_PROJECT, "Foreign project", "other-org"),
    ] {
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, $2, 'local', $3, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')")
            .bind(id)
            .bind(org)
            .bind(name)
            .execute(pool)
            .await?;
    }
    sqlx::query("INSERT INTO queue_health_settings (id, org_id, factory_project_id, config, created_at, updated_at) VALUES ('a7400000-0000-4000-8000-000000000001', 'local', $1, '{\"thresholdsSeconds\":[30,120,3600]}'::jsonb, now(), now()), ('a7400000-0000-4000-8000-000000000002', 'other-org', $1, '{\"thresholdsSeconds\":[5]}'::jsonb, now(), now())")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO audit_events (id, org_id, actor_id, actor_type, action, targets, metadata, factory_project_id, project_repository_id, context, occurred_at) VALUES ($1::uuid, 'local', 'signal-human', 'human', 'factory.board.created', '[{\"type\":\"board\",\"id\":\"visible-board\"}]'::jsonb, '{\"__actorProfile\":{\"name\":\"Signal Human\",\"avatarUrl\":\"https://example.test/signal.png\"}}'::jsonb, $2, NULL, '{}'::jsonb, '2026-01-02T00:00:00Z'), ('a7200000-0000-4000-8000-000000000002', 'local', 'signal-other', 'human', 'factory.board.created', '[]'::jsonb, '{}'::jsonb, $3, NULL, '{}'::jsonb, '2026-01-03T00:00:00Z'), ('a7200000-0000-4000-8000-000000000003', 'other-org', 'signal-foreign', 'human', 'factory.board.created', '[]'::jsonb, '{}'::jsonb, $2, NULL, '{}'::jsonb, '2026-01-04T00:00:00Z')")
        .bind(HUMAN_EVENT)
        .bind(PROJECT)
        .bind(OTHER_PROJECT)
        .execute(pool)
        .await?;

    sqlx::query("INSERT INTO source_control_installations (id, integration_id, org_id, connected_by_user_id, external_id, account_name, account_type, provider_metadata, created_at) VALUES ($1::uuid, 'github', 'local', 'local', 'signal-install', 'Signal Org', 'Organization', '{}'::jsonb, '2026-01-01T00:00:00Z')")
        .bind(INSTALLATION)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO source_control_repositories (id, installation_id, external_id, slug, default_branch, provider_metadata, created_at, updated_at) VALUES ($1::uuid, $2, 'signal-repo', 'signal/project', 'main', '{}'::jsonb, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')")
        .bind(REPOSITORY)
        .bind(INSTALLATION)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) VALUES ($1::uuid, $2, 'github', $3, 'local', '2026-01-01T00:00:00Z')")
        .bind(CONNECTION)
        .bind(PROJECT)
        .bind(INSTALLATION)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_project_repositories (id, connection_id, repository_id, branch, position, in_environment, last_build_status, created_at, updated_at) VALUES ($1::uuid, $2, $3, 'main', 1, true, 'configured', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')")
        .bind(PROJECT_REPOSITORY)
        .bind(CONNECTION)
        .bind(REPOSITORY)
        .execute(pool)
        .await?;
    for (id, session, owner, branch, title, project, created) in [
        (
            "a7500000-0000-4000-8000-000000000001",
            SESSION_ID,
            format!("factory-project:{PROJECT}"),
            "factory/project-signal",
            "Visible project session",
            PROJECT,
            "2026-01-01T01:00:00Z",
        ),
        (
            "a7500000-0000-4000-8000-000000000002",
            "private-peer-session",
            "peer-user".to_owned(),
            "user/private",
            "Private peer session",
            PROJECT,
            "2026-01-02T01:00:00Z",
        ),
        (
            "a7500000-0000-4000-8000-000000000003",
            "other-project-session",
            format!("factory-project:{OTHER_PROJECT}"),
            "factory/other",
            "Other project session",
            OTHER_PROJECT,
            "2026-01-03T01:00:00Z",
        ),
    ] {
        sqlx::query("INSERT INTO source_control_sessions (id, session_id, project_repository_id, factory_project_id, org_id, user_id, branch, base_branch, title, visibility, created_at, updated_at) VALUES ($1::uuid, $2, $3, $4, 'local', $5, $6, 'main', $7, $8, $9::timestamptz, $9::timestamptz)")
            .bind(id)
            .bind(session)
            .bind(PROJECT_REPOSITORY)
            .bind(project)
            .bind(owner)
            .bind(branch)
            .bind(title)
            .bind(if session == "private-peer-session" { "private" } else { "org" })
            .bind(created)
            .execute(pool)
            .await?;
    }

    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES ($1::uuid, 'local', $2, 'Visible signal card', '2026-01-01T00:00:00Z', '2026-01-06T00:00:00Z')")
        .bind(WORK_ITEM)
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES ('f7100000-0000-4000-8000-000000000097', 'local', $1, 'Human work', '2026-01-01T00:00:00Z', '2026-01-03T00:00:00Z')")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) VALUES ('f7100000-0000-4000-8000-000000000099', 'local', $1, 'Unrelated metrics card', '2026-01-01T00:00:00Z', '2026-01-07T00:00:00Z')")
        .bind(OTHER_PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_boards (id, org_id, factory_project_id, board_key, name, position, revision, created_by, created_at, updated_by, updated_at) VALUES ('a7600000-0000-4000-8000-000000000001', 'local', $1, 'work', 'Work', 0, 1, 'factory:new-project', '2026-01-01T00:00:00Z', 'factory:new-project', '2026-01-01T00:00:00Z')")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    for (index, (phase, kind)) in [
        ("intake", "resting"),
        ("planning", "working"),
        ("execute", "working"),
        ("pr-review", "working"),
        ("done", "terminal"),
        ("canceled", "terminal"),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query("INSERT INTO board_phases (id, org_id, factory_project_id, board_key, phase_key, position, name, kind, next_phases, auto_start) VALUES ($1::uuid, 'local', $2, 'work', $3, $4, $3, $5, '[]'::jsonb, false)")
            .bind(format!("a7600000-0000-4000-8000-{:012x}", index + 2))
            .bind(PROJECT)
            .bind(phase)
            .bind(index as i32)
            .bind(kind)
            .execute(pool)
            .await?;
    }
    sqlx::query("INSERT INTO factory_board_definition_versions (id, org_id, factory_project_id, version, seeded_boards, applied_migrations, updated_at) VALUES ('a7600000-0000-4000-8000-000000000010', 'local', $1, 'project-signals', '[\"work\"]'::jsonb, '[\"work-phase-runners-v1\",\"self-review-switch-v1\",\"auto-run-switch-v1\",\"work-phase-outcomes-v1\"]'::jsonb, '2026-01-01T00:00:00Z')")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES ('f7100000-0000-4000-8000-000000000096', 'local', $1, 'f7100000-0000-4000-8000-000000000097', 'work', '[\"done\"]'::jsonb, '[{\"stage\":\"done\",\"enteredAt\":\"2026-01-03T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, '{}'::jsonb, 'local', '2026-01-01T00:00:00Z', '2026-01-03T00:00:00Z')")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES ('f7100000-0000-4000-8000-000000000098', 'local', $1, 'f7100000-0000-4000-8000-000000000099', 'work', '[\"done\"]'::jsonb, '[{\"stage\":\"done\",\"enteredAt\":\"2026-01-07T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, '{}'::jsonb, 'local', '2026-01-01T00:00:00Z', '2026-01-07T00:00:00Z')")
        .bind(OTHER_PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, created_by, created_at, updated_at) VALUES ($1::uuid, 'local', $2, $3::uuid, 'work', '[\"planning\"]'::jsonb, '[{\"stage\":\"planning\",\"enteredAt\":\"2026-01-03T00:00:00.000Z\",\"exitedAt\":\"2026-01-06T00:00:00.000Z\",\"exitedBy\":\"local\"},{\"stage\":\"done\",\"enteredAt\":\"2026-01-06T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, $4::jsonb, 'local', '2026-01-03T00:00:00Z', '2026-01-06T00:00:00Z')")
        .bind(BOARD_ITEM)
        .bind(PROJECT)
        .bind(WORK_ITEM)
        .bind(json!({"work":{"sessionId":SESSION_ID,"threadId":THREAD_ID}}))
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, available_at, created_at, updated_at) VALUES ($1::uuid, 'local', $2, 'signal-evaluation', $3, 'project-signal-waiting', '[]'::jsonb, '{\"type\":\"transition\",\"board\":\"work\",\"stage\":\"execute\"}'::jsonb, 'proposed', 0, 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')")
        .bind(SIGNAL_DECISION_ID)
        .bind(PROJECT)
        .bind(BOARD_ITEM)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_deferred_decisions (id, org_id, factory_project_id, evaluation_id, work_item_id, idempotency_key, causal_chain, decision, status, attempts, failure_occurrence, available_at, created_at, updated_at) VALUES ('a7300000-0000-4000-8000-000000000002', 'local', $1, 'other-signal-evaluation', 'f7100000-0000-4000-8000-000000000098', 'other-project-signal-waiting', '[]'::jsonb, '{\"type\":\"transition\",\"board\":\"work\",\"stage\":\"execute\"}'::jsonb, 'proposed', 0, 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')")
        .bind(OTHER_PROJECT)
        .execute(pool)
        .await?;
    Ok(())
}
