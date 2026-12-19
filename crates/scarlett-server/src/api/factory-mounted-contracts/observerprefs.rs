use super::*;

const OM_CONFIG: &str = "/web/config/om";
const OM_ATTACHMENTS: &str = "/web/config/om/observe-attachments";
const OM_THRESHOLDS: &str = "/web/config/om/thresholds";
const OM_OBSERVER_MODEL: &str = "/web/config/om/observer/model";
const OM_REFLECTOR_MODEL: &str = "/web/config/om/reflector/model";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mounted_om_reads_and_persists_attachment_threshold_and_observer_preferences() -> TestResult
{
    let fx = fixture().await?;
    sqlx::query(
        "INSERT INTO public.memory_settings
           (id, org_id, user_id, observe_attachments, observation_threshold,
            reflection_threshold, created_at, updated_at)
         VALUES (gen_random_uuid(), 'local', 'local', 'false'::jsonb, 34678, 40000, now(), now())",
    )
    .execute(&fx.pool)
    .await?;
    let router = catalog_router(&fx);

    let (status, initial) = send(&router, Method::GET, OM_CONFIG, None).await?;
    assert_eq!(status, StatusCode::OK, "{initial}");
    assert_eq!(initial["config"]["observeAttachments"], false);
    assert_eq!(initial["config"]["observationThreshold"], 34678);
    assert_eq!(initial["config"]["reflectionThreshold"], 40000);

    let (status, attachments) = send(
        &router,
        Method::PUT,
        OM_ATTACHMENTS,
        Some(json!({"value":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{attachments}");
    assert_eq!(attachments["config"]["observeAttachments"], true);

    let (status, thresholds) = send(
        &router,
        Method::PUT,
        OM_THRESHOLDS,
        Some(json!({"observationThreshold":42000.5,"reflectionThreshold":1500.4})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{thresholds}");
    assert_eq!(thresholds["config"]["observationThreshold"], 42001);
    assert_eq!(thresholds["config"]["reflectionThreshold"], 1500);

    let observer_model = "anthropic/claude-x";
    let (status, model) = send(
        &router,
        Method::PUT,
        OM_OBSERVER_MODEL,
        Some(json!({"modelId":observer_model})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{model}");
    assert_eq!(model["config"]["observer"]["model"], observer_model);
    assert_eq!(model["config"]["observerModelId"], observer_model);

    let reflector_model = "openai/gpt-6-luna";
    let (status, reflector) = send(
        &router,
        Method::PUT,
        OM_REFLECTOR_MODEL,
        Some(json!({"modelId":reflector_model})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reflector}");
    assert_eq!(reflector["config"]["reflector"]["model"], reflector_model);
    assert_eq!(reflector["config"]["reflectorModelId"], reflector_model);

    let persisted: (
        Option<Value>,
        Option<i32>,
        Option<i32>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT observe_attachments, observation_threshold, reflection_threshold,
                observer_model_id, reflector_model_id
         FROM public.memory_settings WHERE org_id = 'local' AND user_id = 'local'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        persisted,
        (
            Some(json!(true)),
            Some(42001),
            Some(1500),
            Some(observer_model.to_owned()),
            Some(reflector_model.to_owned()),
        )
    );

    let (status, readback) = send(&router, Method::GET, OM_CONFIG, None).await?;
    assert_eq!(status, StatusCode::OK, "{readback}");
    assert_eq!(readback["config"]["observeAttachments"], true);
    assert_eq!(readback["config"]["observationThreshold"], 42001);
    assert_eq!(readback["config"]["reflectionThreshold"], 1500);
    assert_eq!(readback["config"]["observer"]["model"], observer_model);
    assert_eq!(readback["config"]["reflector"]["model"], reflector_model);
    Ok(())
}

#[tokio::test]
async fn mounted_telemetry_activity_accepts_local_valid_payload_and_rejects_invalid_page()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/web/telemetry/activity",
        Some(json!({"activity":"page_view","page":"work"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
    assert_eq!(body, Value::Null);

    let (status, body) = send(
        &router,
        Method::POST,
        "/web/telemetry/activity",
        Some(json!({"activity":"page_view","page":"dashboard"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, Value::Null);
    Ok(())
}

#[tokio::test]
async fn mounted_status_reports_empty_problem_list() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let (status, body) = send(&router, Method::GET, "/web/status", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"problems":[]}));
    Ok(())
}
