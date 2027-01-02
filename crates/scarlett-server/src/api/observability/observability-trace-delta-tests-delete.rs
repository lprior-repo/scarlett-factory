use super::*;

const DELETE_TRACES: &str = "/api/observability/traces/delete";
const KINDS: [&str; 4] = ["feedback", "log", "metric", "score"];
const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "00000000-0000-4000-8000-000000000002";
type TestResult<T> = Result<T, Box<dyn Error>>;

async fn delete_request(
    router: &Router,
    body: String,
    origin: Option<&str>,
) -> TestResult<Response> {
    delete_with_type(router, body, origin, "application/json").await
}

async fn delete_with_type(
    router: &Router,
    body: String,
    origin: Option<&str>,
    content_type: &str,
) -> TestResult<Response> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(DELETE_TRACES)
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, content_type)
        .header("x-scarlett-project", PROJECT);
    let request = request
        .header(header::ORIGIN, origin.unwrap_or("http://localhost"))
        .body(Body::from(body))?;
    Ok(timeout(REQUEST_LIMIT, router.clone().oneshot(request)).await??)
}

async fn seed_projects(pool: &PgPool) -> TestResult<()> {
    for project in [PROJECT, OTHER_PROJECT] {
        sqlx::query(
            "INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Trace delete fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
        )
        .bind(project)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn seed_cascade(pool: &PgPool) -> TestResult<()> {
    seed_projects(pool).await?;
    let now = "2026-01-01 10:00:00";
    for (trace, span) in [("expire", "root"), ("keep", "other-root")] {
        insert_root(pool, trace, span, now, None).await?;
    }
    insert_child(pool, "expire", "child", "root", now).await?;
    sqlx::query(
        r#"UPDATE public.scarlett_ai_spans
           SET "organizationId"='local',"userId"='local',project_id=$1::uuid
           WHERE "traceId" IN ('expire','keep')"#,
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    for (span, organization, user, project) in [
        ("peer-org", "peer", "local", PROJECT),
        ("peer-user", "local", "peer", PROJECT),
        ("peer-project", "local", "local", OTHER_PROJECT),
    ] {
        sqlx::query(r#"INSERT INTO public.scarlett_ai_spans
            ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt","parentSpanId","organizationId","userId",project_id)
            VALUES ('expire',$1,'Peer span','agent_run',false,now(),now(),'root',$2,$3,$4::uuid)"#)
            .bind(span).bind(organization).bind(user).bind(project).execute(pool).await?;
    }
    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
            ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt",project_id)
            VALUES ('expire','unscoped','Unscoped root','agent_run',false,now(),now(),NULL)"#,
    )
    .execute(pool)
    .await?;
    let rows = [
        (
            "remove",
            json!({"traceId":"expire","organizationId":"local","userId":"local","projectId":PROJECT}),
        ),
        ("no-trace", json!({"resourceId":"local"})),
        ("other-trace", json!({"traceId":"keep"})),
        (
            "peer-org",
            json!({"traceId":"expire","organizationId":"peer","userId":"local","projectId":PROJECT}),
        ),
        (
            "peer-user",
            json!({"traceId":"expire","organizationId":"local","userId":"peer","projectId":PROJECT}),
        ),
        (
            "peer-project",
            json!({"traceId":"expire","organizationId":"local","userId":"local","projectId":OTHER_PROJECT}),
        ),
        ("unscoped", json!({"traceId":"expire"})),
    ];
    for kind in KINDS {
        for (id, payload) in &rows {
            sqlx::query("INSERT INTO public.scarlett_observability_events(kind,id,payload,project_id) VALUES ($1,$2,$3,($3::jsonb->>'projectId')::uuid)")
                .bind(kind).bind(id).bind(payload).execute(pool).await?;
        }
    }
    for (id, trace, organization, user, project) in [
        ("remove", "expire", "local", "local", PROJECT),
        ("other-trace", "keep", "local", "local", PROJECT),
        ("peer-org", "expire", "peer", "local", PROJECT),
        ("peer-user", "expire", "local", "peer", PROJECT),
        ("peer-project", "expire", "local", "local", OTHER_PROJECT),
    ] {
        sqlx::query(
            r#"INSERT INTO public.scarlett_scorers
               (id,"runId","userId","organizationId","projectId","scorerId","entityId","traceId",scorer,input,output,source,entity,score,"createdAt","updatedAt")
               VALUES ($1,'run',$2,$3,$4,'scorer','entity',$5,'{}','{}','{}','local','{}',1.0,now(),now())"#,
        )
        .bind(id)
        .bind(user)
        .bind(organization)
        .bind(project)
        .bind(trace)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn scorer_keys(pool: &PgPool) -> TestResult<Vec<String>> {
    Ok(
        sqlx::query_scalar("SELECT id FROM public.scarlett_scorers ORDER BY id")
            .fetch_all(pool)
            .await?,
    )
}

async fn span_keys(pool: &PgPool) -> TestResult<Vec<(String, String)>> {
    Ok(
        sqlx::query_as(r#"SELECT "traceId","spanId" FROM public.scarlett_ai_spans ORDER BY 1,2"#)
            .fetch_all(pool)
            .await?,
    )
}

async fn event_keys(pool: &PgPool) -> TestResult<Vec<(String, String)>> {
    Ok(
        sqlx::query_as("SELECT kind,id FROM public.scarlett_observability_events ORDER BY 1,2")
            .fetch_all(pool)
            .await?,
    )
}

async fn change_counts(pool: &PgPool) -> TestResult<(i64, i64)> {
    Ok(sqlx::query_as("SELECT (SELECT count(*) FROM public.scarlett_span_changes WHERE removed), (SELECT count(*) FROM public.scarlett_signal_changes WHERE id='remove')")
        .fetch_one(pool).await?)
}

#[tokio::test]
async fn delete_cascades_only_visible_rows_and_captures_removal_once() -> TestResult<()> {
    // Given a local root and child, four attached signal kinds, and unrelated/peer rows.
    let fx = fixture().await?;
    seed_cascade(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let request = json!({"traceIds":["expire", "absent", "expire"], "organizationId":"peer"});

    // When the same request is submitted twice, it stays idempotent by trace identity.
    for _ in 0..2 {
        let response = delete_request(&router, request.to_string(), None).await?;
        assert_eq!(
            response_json(response, StatusCode::OK).await?,
            json!({"success":true})
        );
    }

    // Then only the local cascade is gone, and both outboxes saw the committed deletes.
    let spans = span_keys(&fx.pool).await?;
    assert_eq!(
        spans
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect::<Vec<_>>(),
        [
            ("expire", "peer-org"),
            ("expire", "peer-project"),
            ("expire", "unscoped"),
            ("keep", "other-root")
        ]
    );
    let events = event_keys(&fx.pool).await?;
    let expected = KINDS
        .into_iter()
        .flat_map(|kind| {
            [
                "no-trace",
                "other-trace",
                "peer-org",
                "peer-project",
                "unscoped",
            ]
            .map(|id| (kind, id))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        events
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(change_counts(&fx.pool).await?, (1, 8));
    assert_eq!(
        scorer_keys(&fx.pool).await?,
        ["other-trace", "peer-org", "peer-project"]
    );
    let removed: (String, String) =
        sqlx::query_as("SELECT trace_id,span_id FROM public.scarlett_span_changes WHERE removed")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(removed, ("expire".to_owned(), "root".to_owned()));
    Ok(())
}

#[tokio::test]
async fn multipart_delete_cascades_the_decoded_trace_ids_only() -> TestResult<()> {
    let fx = fixture().await?;
    seed_cascade(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let raw = concat!(
        "--trace-fixture\r\nContent-Disposition: form-data; name=\"traceIds\"\r\n\r\n[\"keep\"]\r\n",
        "--trace-fixture\r\nContent-Disposition: form-data; name=\"traceIds\"\r\n\r\n[\"expire\"]\r\n",
        "--trace-fixture--\r\n"
    );
    let response = delete_with_type(
        &router,
        raw.to_owned(),
        None,
        "multipart/form-data; boundary=trace-fixture",
    )
    .await?;
    assert_eq!(
        response_json(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    assert_eq!(
        span_keys(&fx.pool).await?,
        [
            ("expire".to_owned(), "peer-org".to_owned()),
            ("expire".to_owned(), "peer-project".to_owned()),
            ("expire".to_owned(), "unscoped".to_owned()),
            ("keep".to_owned(), "other-root".to_owned()),
        ]
    );
    assert!(
        event_keys(&fx.pool)
            .await?
            .iter()
            .all(|(_, id)| id != "remove")
    );
    assert_eq!(change_counts(&fx.pool).await?, (1, 8));
    Ok(())
}

#[tokio::test]
async fn delete_rolls_back_spans_signals_and_audit_when_storage_rejects_a_delete() -> TestResult<()>
{
    // Given an existing cascade and a storage failure on one of its signal rows.
    let fx = fixture().await?;
    seed_cascade(&fx.pool).await?;
    let spans_before = span_keys(&fx.pool).await?;
    let events_before = event_keys(&fx.pool).await?;
    let scorers_before = scorer_keys(&fx.pool).await?;
    let changes_before = change_counts(&fx.pool).await?;
    sqlx::raw_sql(
        r#"
        CREATE FUNCTION public.reject_feedback_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'fixture rejects feedback delete'; END;
        $$;
        CREATE TRIGGER reject_feedback_fixture BEFORE DELETE ON public.scarlett_observability_events
        FOR EACH ROW WHEN (OLD.kind = 'feedback' AND OLD.id = 'remove')
        EXECUTE FUNCTION public.reject_feedback_fixture();
        CREATE FUNCTION public.reject_scorer_fixture() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN RAISE EXCEPTION 'fixture rejects scorer delete'; END;
        $$;
        CREATE TRIGGER reject_scorer_fixture BEFORE DELETE ON public.scarlett_scorers
        FOR EACH ROW WHEN (OLD.id = 'remove')
        EXECUTE FUNCTION public.reject_scorer_fixture();
    "#,
    )
    .execute(&fx.pool)
    .await?;

    // When asked to delete the cascade, the storage failure must not become success.
    let router = router_for(&fx).await?;
    let response =
        delete_request(&router, json!({"traceIds":["expire"]}).to_string(), None).await?;
    let error = response_json(response, StatusCode::INTERNAL_SERVER_ERROR).await?;

    // Then neither table nor its outbox has changed.
    assert_eq!(error, json!({"error":"Error deleting traces"}));
    assert_eq!(span_keys(&fx.pool).await?, spans_before);
    assert_eq!(event_keys(&fx.pool).await?, events_before);
    assert_eq!(scorer_keys(&fx.pool).await?, scorers_before);
    assert_eq!(change_counts(&fx.pool).await?, changes_before);
    sqlx::raw_sql("DROP TRIGGER reject_feedback_fixture ON public.scarlett_observability_events")
        .execute(&fx.pool)
        .await?;
    let response =
        delete_request(&router, json!({"traceIds":["expire"]}).to_string(), None).await?;
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(span_keys(&fx.pool).await?, spans_before);
    assert_eq!(event_keys(&fx.pool).await?, events_before);
    assert_eq!(scorer_keys(&fx.pool).await?, scorers_before);
    assert_eq!(change_counts(&fx.pool).await?, changes_before);
    Ok(())
}

#[tokio::test]
async fn delete_rejects_untrusted_oversized_and_invalid_input_without_mutating_storage()
-> TestResult<()> {
    // Given stored rows and a local-only delete API.
    let fx = fixture().await?;
    seed_cascade(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let valid = json!({"traceIds":["expire"]}).to_string();
    let spans_before = span_keys(&fx.pool).await?;
    let events_before = event_keys(&fx.pool).await?;
    let scorers_before = scorer_keys(&fx.pool).await?;

    // When an unauthorized, too-large, invalid or empty request arrives.
    let denied = delete_request(&router, valid.clone(), Some("https://outside.example")).await?;
    assert_eq!(
        response_json(denied, StatusCode::UNAUTHORIZED).await?,
        json!({"error":"Authentication required."})
    );
    let mut oversized = valid;
    oversized.extend(std::iter::repeat_n(' ', 262_144));
    let too_large = delete_request(&router, oversized, None).await?;
    assert_eq!(
        response_json(too_large, StatusCode::PAYLOAD_TOO_LARGE).await?,
        json!({"error":"Request body too large"})
    );
    for (body, field, message) in [
        (
            json!({}),
            "traceIds",
            "Invalid input: expected array, received undefined",
        ),
        (
            json!({"traceIds":["expire", 42]}),
            "traceIds.1",
            "Invalid input: expected string, received number",
        ),
        (
            json!({"traceIds":vec!["expire"; 1001]}),
            "traceIds",
            "Too big: expected array to have <=1000 items",
        ),
    ] {
        let response = delete_request(&router, body.to_string(), None).await?;
        assert_eq!(
            response_json(response, StatusCode::BAD_REQUEST).await?,
            json!({"error":"Invalid request body", "issues":[{"field":field,"message":message}]})
        );
    }
    let empty = delete_request(&router, json!({"traceIds":[]}).to_string(), None).await?;
    assert_eq!(
        response_json(empty, StatusCode::OK).await?,
        json!({"success":true})
    );

    // Then all rows and their existing audit state are intact.
    assert_eq!(span_keys(&fx.pool).await?, spans_before);
    assert_eq!(event_keys(&fx.pool).await?, events_before);
    assert_eq!(scorer_keys(&fx.pool).await?, scorers_before);
    assert_eq!(change_counts(&fx.pool).await?, (0, 4));
    Ok(())
}

#[tokio::test]
async fn delete_removes_only_the_requested_project() -> TestResult<()> {
    let fx = fixture().await?;
    seed_projects(&fx.pool).await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_ai_spans
            ("traceId","spanId",name,"spanType","isEvent","startedAt","createdAt","parentSpanId","organizationId","userId",project_id)
            VALUES
                ('shared-trace','local-root','Owned root','agent_run',false,now(),now(),NULL,'local','local',$1::uuid),
                ('shared-trace','other-project-root','Other project root','agent_run',false,now(),now(),NULL,'local','local',$2::uuid),
                ('shared-trace','other-org-root','Other org root','agent_run',false,now(),now(),NULL,'other-org','other-user',$1::uuid),
                ('shared-trace','unscoped-root','Unscoped root','agent_run',false,now(),now(),NULL,NULL,NULL,NULL)"#,
    )
    .bind(PROJECT)
    .bind(OTHER_PROJECT)
    .execute(&fx.pool)
    .await?;
    for kind in KINDS {
        for (id, payload) in [
            (
                format!("local-{kind}"),
                json!({"traceId":"shared-trace","organizationId":"local","userId":"local","projectId":PROJECT}),
            ),
            (
                format!("other-project-{kind}"),
                json!({"traceId":"shared-trace","organizationId":"local","userId":"local","projectId":OTHER_PROJECT}),
            ),
            (
                format!("other-org-{kind}"),
                json!({"traceId":"shared-trace","organizationId":"other-org","userId":"other-user","projectId":PROJECT}),
            ),
            (
                format!("unscoped-{kind}"),
                json!({"traceId":"shared-trace"}),
            ),
        ] {
            sqlx::query("INSERT INTO public.scarlett_observability_events(kind,id,payload,project_id) VALUES ($1,$2,$3,($3::jsonb->>'projectId')::uuid)")
                .bind(kind)
                .bind(id)
                .bind(payload)
                .execute(&fx.pool)
                .await?;
        }
    }
    let router = router_for(&fx).await?;
    let response = delete_request(
        &router,
        json!({"traceIds":["shared-trace"]}).to_string(),
        None,
    )
    .await?;
    assert_eq!(
        response_json(response, StatusCode::OK).await?,
        json!({"success":true})
    );
    assert_eq!(
        span_keys(&fx.pool).await?,
        [
            ("shared-trace".to_owned(), "other-org-root".to_owned()),
            ("shared-trace".to_owned(), "other-project-root".to_owned()),
            ("shared-trace".to_owned(), "unscoped-root".to_owned()),
        ]
    );
    let mut expected_events = KINDS
        .into_iter()
        .flat_map(|kind| {
            ["other-org", "other-project", "unscoped"]
                .map(|owner| (kind.to_owned(), format!("{owner}-{kind}")))
        })
        .collect::<Vec<_>>();
    expected_events.sort();
    assert_eq!(event_keys(&fx.pool).await?, expected_events);
    Ok(())
}

#[tokio::test]
async fn delete_distinguishes_missing_and_malformed_json() -> TestResult<()> {
    let fx = fixture().await?;
    seed_cascade(&fx.pool).await?;
    let scorers_before = scorer_keys(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let absent = delete_with_type(
        &router,
        json!({"traceIds":["expire"]}).to_string(),
        None,
        "text/plain",
    )
    .await?;
    assert_eq!(
        response_json(absent, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid request body","issues":[{"field":"root","message":"Invalid input: expected object, received undefined"}]})
    );
    let malformed = delete_request(&router, "{".to_owned(), None).await?;
    assert_eq!(
        response_json(malformed, StatusCode::BAD_REQUEST).await?,
        json!({"error":"Invalid request body","issues":[{"field":"body","message":"Expected property name or '}' in JSON at position 1 (line 1 column 2)"}]})
    );
    for content_type in [
        "multipart/form-data",
        "multipart/form-data; boundary=trace-fixture",
    ] {
        let malformed = delete_with_type(&router, "invalid".to_owned(), None, content_type).await?;
        assert_eq!(
            response_json(malformed, StatusCode::BAD_REQUEST).await?,
            json!({"error":"Invalid request body","issues":[{"field":"body","message":"Failed to parse body as FormData."}]})
        );
    }
    assert_eq!(change_counts(&fx.pool).await?, (0, 4));
    assert_eq!(span_keys(&fx.pool).await?.len(), 7);
    assert_eq!(event_keys(&fx.pool).await?.len(), 28);
    assert_eq!(scorer_keys(&fx.pool).await?, scorers_before);
    Ok(())
}

#[tokio::test]
async fn delete_requires_an_existing_project_without_mutating_storage() -> TestResult<()> {
    let fx = fixture().await?;
    seed_cascade(&fx.pool).await?;
    let router = router_for(&fx).await?;
    let spans_before = span_keys(&fx.pool).await?;
    let events_before = event_keys(&fx.pool).await?;
    let scorers_before = scorer_keys(&fx.pool).await?;
    for (project, status, error) in [
        (
            None,
            StatusCode::BAD_REQUEST,
            "Select a project with X-Scarlett-Project.",
        ),
        (
            Some("00000000-0000-4000-8000-000000000099"),
            StatusCode::NOT_FOUND,
            "Project not found.",
        ),
    ] {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(DELETE_TRACES)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(project) = project {
            builder = builder.header("x-scarlett-project", project);
        }
        let response = router
            .clone()
            .oneshot(builder.body(Body::from(json!({"traceIds":["expire"]}).to_string()))?)
            .await?;
        assert_eq!(
            response_json(response, status).await?["error"],
            json!(error)
        );
    }
    assert_eq!(span_keys(&fx.pool).await?, spans_before);
    assert_eq!(event_keys(&fx.pool).await?, events_before);
    assert_eq!(scorer_keys(&fx.pool).await?, scorers_before);
    Ok(())
}
