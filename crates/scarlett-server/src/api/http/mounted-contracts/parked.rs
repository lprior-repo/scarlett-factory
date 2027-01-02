use super::*;
use scarlett_runtime::turn::approval_park::{
    ApprovalHub, ParkWait, ParkingApprovalGate, Response as ParkedResponse,
};
use scarlett_runtime::turn::controller_turn::{ApprovalDecision, AsyncApprovalGate};
use std::sync::Arc;

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let (status, _, bytes) = raw_project(router, method, path, Some(PROJECT), body).await?;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, value))
}

struct Close(Arc<ApprovalHub>);
impl Drop for Close {
    fn drop(&mut self) {
        let _ = self.0.close();
    }
}

#[tokio::test]
async fn parked_calls_wake_once_on_their_bound_thread_and_record_each_decision() -> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let mut storage =
        crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.integrations = INTEGRATIONS;
    storage.native_features = true;
    let (_shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let runtime = crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown_rx);
    let registry = Arc::clone(&runtime.registry);
    let router = crate::units::router(
        storage,
        Arc::default(),
        Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    );
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":SESSION_PARKED,"resourceId":PROJECT,"threadId":SESSION_PARKED})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let hub = registry
        .live_gate(SESSION_PARKED)
        .await
        .ok_or("missing controller")?;
    let _guard = Close(hub.clone());
    let wait = |call: &'static str, tool: &'static str| {
        let hub = hub.clone();
        tokio::spawn(async move {
            let mut gate = ParkingApprovalGate::new(hub, SESSION_PARKED, "live-run");
            let args = json!({});
            gate.decide(call, tool, &args).await
        })
    };
    let publish = wait("publish-call", "publish_patch");
    let edit = wait("edit-call", "edit_file");
    let other = hub.clone();
    let pending = tokio::task::spawn_blocking(move || {
        other.wait_for_parked_within(2, Duration::from_secs(3))
    })
    .await??;
    assert_eq!(pending, ParkWait::Parked);
    let path = format!("/web/user-sessions/{SESSION_PARKED}/parked-approval");
    let (status, ambiguous) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"decision":"approve"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{ambiguous}");
    assert!(
        ambiguous["error"]
            .as_str()
            .is_some_and(|s| s.contains("publish-call") && s.contains("edit-call"))
    );
    let approve = || {
        send(
            &router,
            Method::POST,
            &path,
            Some(json!({"decision":"approve","toolCallId":" publish-call "})),
        )
    };
    let (first, second) = tokio::try_join!(approve(), approve())?;
    let (accepted, rejected) = if first.0 == StatusCode::OK {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(
        accepted,
        (
            StatusCode::OK,
            json!({"answered":"approve","toolCallId":"publish-call","toolName":"publish_patch","sessionId":SESSION_PARKED})
        )
    );
    assert_eq!(rejected.0, StatusCode::CONFLICT);
    assert_eq!(
        timeout(Duration::from_secs(2), publish).await???,
        ApprovalDecision::Approved
    );
    let other_thread = "mounted-parked-other-thread";
    let other_hub = hub.clone();
    let other_call = tokio::spawn(async move {
        let mut gate = ParkingApprovalGate::new(other_hub, other_thread, "other-run");
        let args = json!({});
        gate.decide("other-call", "other_tool", &args).await
    });
    let other = hub.clone();
    let pending = tokio::task::spawn_blocking(move || {
        other.wait_for_parked_within(2, Duration::from_secs(3))
    })
    .await??;
    assert_eq!(pending, ParkWait::Parked);
    let (status, wrong_thread) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"decision":"approve","toolCallId":"other-call"})),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{wrong_thread}");
    assert!(
        wrong_thread["error"]
            .as_str()
            .is_some_and(|message| message.contains("Nothing is waiting"))
    );
    let parked_calls = hub.with_state(|state| state.parked())?;
    assert!(parked_calls.iter().any(|(call, _, thread, _, _)| {
        call == "other-call" && thread.as_deref() == Some(other_thread)
    }));
    assert!(
        parked_calls
            .iter()
            .any(|(call, _, thread, _, _)| call == "edit-call"
                && thread.as_deref() == Some(SESSION_PARKED))
    );
    hub.respond_to_approval(ParkedResponse {
        call: Some("other-call"),
        thread: Some(other_thread),
        run: Some("other-run"),
        decision: Some("approve"),
        ..Default::default()
    })?;
    assert_eq!(
        timeout(Duration::from_secs(2), other_call).await???,
        ApprovalDecision::Approved
    );

    let same_call = wait("same-call", "same_thread_tool");
    let other_hub = hub.clone();
    let same_call_on_other_thread = tokio::spawn(async move {
        let mut gate = ParkingApprovalGate::new(other_hub, other_thread, "other-run");
        let args = json!({});
        gate.decide("same-call", "other_thread_tool", &args).await
    });
    let other = hub.clone();
    let pending = tokio::task::spawn_blocking(move || {
        other.wait_for_parked_within(3, Duration::from_secs(3))
    })
    .await??;
    assert_eq!(pending, ParkWait::Parked);
    let (status, selected) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"decision":"approve","toolCallId":"same-call"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{selected}");
    assert_eq!(selected["toolCallId"], "same-call");
    assert_eq!(selected["toolName"], "same_thread_tool");
    assert_eq!(
        timeout(Duration::from_secs(2), same_call).await???,
        ApprovalDecision::Approved
    );
    let still_parked = hub.with_state(|state| state.parked())?;
    assert!(still_parked.iter().any(|(call, tool, thread, _, _)| {
        call == "same-call"
            && tool == "other_thread_tool"
            && thread.as_deref() == Some(other_thread)
    }));
    assert!(!still_parked.iter().any(|(call, _, thread, _, _)| {
        call == "same-call" && thread.as_deref() == Some(SESSION_PARKED)
    }));
    hub.respond_to_approval(ParkedResponse {
        call: Some("same-call"),
        thread: Some(other_thread),
        run: Some("other-run"),
        decision: Some("approve"),
        ..Default::default()
    })?;
    assert_eq!(
        timeout(Duration::from_secs(2), same_call_on_other_thread).await???,
        ApprovalDecision::Approved
    );

    let (status, denied) = send(
        &router,
        Method::POST,
        &path,
        Some(json!({"decision":"decline","reason":"  not today "})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{denied}");
    assert_eq!(denied["toolCallId"], "edit-call");
    assert_eq!(
        timeout(Duration::from_secs(2), edit).await???,
        ApprovalDecision::Denied {
            reason: "not today".to_owned()
        }
    );
    let events: Vec<(String, Value, String)> = sqlx::query_as(
        "SELECT action, targets, metadata->>'toolCallId' FROM audit_events WHERE org_id='local' AND factory_project_id=$1 AND metadata->>'sessionId'=$2 AND metadata->>'cause'='web' ORDER BY action, metadata->>'toolCallId'",
    )
    .bind(PROJECT)
    .bind(SESSION_PARKED)
    .fetch_all(&fx.pool)
    .await?;
    let targets = json!([{"type":"session","id":SESSION_PARKED}]);
    assert_eq!(
        events,
        vec![
            (
                "factory.run.approved".into(),
                targets.clone(),
                "publish-call".into()
            ),
            (
                "factory.run.approved".into(),
                targets.clone(),
                "same-call".into()
            ),
            ("factory.run.dismissed".into(), targets, "edit-call".into())
        ]
    );
    Ok(())
}

#[tokio::test]
async fn restart_ends_a_parked_run_and_refuses_the_late_approval() -> TestResult {
    let fx = fixture().await?;
    seed_sessions(&fx.pool).await?;
    let boot = || {
        let mut storage =
            crate::units::agent_controller::test_support::storage_at(&fx.url);
        storage.pool = fx.pool.clone();
        storage.integrations = INTEGRATIONS;
        storage.native_features = true;
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let runtime = crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown);
        let registry = Arc::clone(&runtime.registry);
        let live = Arc::clone(&runtime.live_runs);
        let router = crate::units::router(
            storage,
            Arc::default(),
            Arc::new(tokio::sync::Notify::new()),
            crate::units::Original::Disabled,
            runtime,
        )
        .layer(axum::Extension(stop));
        (router, registry, live)
    };
    let session = "/api/agent-controller/code/sessions";
    let bind = json!({"sessionId":SESSION_PARKED,"resourceId":PROJECT,"threadId":SESSION_PARKED});
    let active_runs = "/api/agent-controller/code/active-runs";
    let answers = [
        (
            format!("/web/user-sessions/{SESSION_PARKED}/parked-approval"),
            json!({"decision":"approve","toolCallId":"publish-call"}),
        ),
        (
            format!("{session}/{SESSION_PARKED}/tool-approval"),
            json!({"toolCallId":"publish-call","approved":true}),
        ),
    ];

    let (router, registry, live) = boot();
    let (status, created) = send(&router, Method::POST, session, Some(bind.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    live.register_run(SESSION_PARKED, "parked-run", true);
    let hub = registry
        .live_gate(SESSION_PARKED)
        .await
        .ok_or("missing controller")?;
    let waiting = hub.clone();
    let call = tokio::spawn(async move {
        let mut gate = ParkingApprovalGate::new(waiting, SESSION_PARKED, "parked-run");
        gate.decide("publish-call", "publish_patch", &json!({}))
            .await
    });
    let other = hub.clone();
    let parked = tokio::task::spawn_blocking(move || {
        other.wait_for_parked_within(1, Duration::from_secs(3))
    })
    .await??;
    assert_eq!(parked, ParkWait::Parked);
    let (_, runs) = send(&router, Method::GET, active_runs, None).await?;
    assert_eq!(runs["runs"][0]["runId"], "parked-run", "{runs}");

    // The process that held the call is gone; only the database is left.
    let (router, _registry, live) = boot();
    let (status, runs) = send(&router, Method::GET, active_runs, None).await?;
    assert_eq!((status, &runs["runs"]), (StatusCode::OK, &json!([])));
    for rebound in [false, true] {
        if rebound {
            let (status, body) = send(&router, Method::POST, session, Some(bind.clone())).await?;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        for (path, answer) in &answers {
            let (status, refused) = send(&router, Method::POST, path, Some(answer.clone())).await?;
            assert!(
                status == StatusCode::CONFLICT
                    || status == StatusCode::NOT_FOUND
                    || refused == json!({"ok":false,"reason":"not_pending"}),
                "{path} ({status}): {refused}"
            );
        }
    }
    assert!(live.active_thread_ids().is_empty());
    assert!(
        live.reserve(SESSION_PARKED).is_ok(),
        "the next message must not be blocked"
    );
    let answered: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE metadata->>'toolCallId'='publish-call'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(answered, 0);
    assert!(
        !call.is_finished(),
        "the late approval must not release the parked call"
    );
    hub.close()?;
    assert!(timeout(Duration::from_secs(2), call).await??.is_err());
    Ok(())
}
