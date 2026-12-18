use super::*;
use crate::units::factory_mastra_api_agent_generate::ProviderEndpointOverride;
use axum::{Json, routing::post};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn approval_survives_router_replacement_and_never_replays_a_decision() -> TestResult {
    let fx = fixture().await?;
    let path = "/api/agents/workflow-builder";
    for (action, id, approve, final_route) in [
        (
            "generate",
            "approved-flow",
            true,
            "approve-tool-call-generate",
        ),
        (
            "generate",
            "declined-flow",
            false,
            "approve-tool-call-generate",
        ),
        ("stream", "resumed-flow", true, "resume-stream"),
        ("stream", "idle-approval", false, "resume-stream-until-idle"),
        ("stream", "direct-approval", true, "approve-tool-call"),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = ProviderEndpointOverride {
            base: format!("http://{}/v1", listener.local_addr()?),
            key: "test-only-provider-key".into(),
        };
        let captured = Arc::new(Mutex::new(Vec::new()));
        let requests = captured.clone();
        let provider = Router::new().route(
            "/v1/responses",
            post(move |Json(input): Json<Value>| {
                let requests = requests.clone();
                async move {
                    let mut calls = requests.lock().unwrap();
                    let stream = input["stream"] == true;
                    calls.push(input);
                    super::workflowbuilder::answer(stream, id, calls.len() > 1)
                }
            }),
        );
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, provider).await;
        });
        let router = router_for(&fx)
            .await?
            .layer(axum::Extension(endpoint.clone()));
        let (status,_,bytes)=raw(&router,Method::POST,&format!("{path}/{action}"),Some(json!({"model":"openai/gpt-4o-mini","runId":id,"messages":"Save this workflow and list it","activeTools":["save-workflow","list-available-workflows"],"requireToolApproval":true}))).await?;
        let initial = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{initial}");
        assert!(initial.contains("suspended"), "{initial}");
        assert!(!initial.contains("Saved."));
        if action == "stream" {
            assert_eq!(
                initial.matches("tool-call-approval").count(),
                2,
                "{initial}"
            );
        } else {
            let body: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(
                body["suspendPayload"]["requireToolApproval"]["toolCallId"],
                "save"
            );
            assert_eq!(body["toolResults"], json!([]));
        }
        drop(router);
        let router = router_for(&fx).await?.layer(axum::Extension(endpoint));
        let lookup = format!("/api/stored/workflows/{id}");
        assert_eq!(
            send(&router, Method::GET, &lookup, None).await?.0,
            StatusCode::NOT_FOUND
        );
        let list = format!("{path}/suspended-runs");
        let (status, listing) = send(&router, Method::GET, &list, None).await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        assert_eq!(listing["runs"][0]["runId"], id, "{listing}");
        assert_eq!(listing["runs"][0]["toolCalls"].as_array().unwrap().len(), 2);
        let first = format!(
            "{path}/{}-tool-call{}",
            if approve { "approve" } else { "decline" },
            if action == "stream" { "" } else { "-generate" }
        );
        let decision = json!({"runId":id,"toolCallId":"save","reason":"not authorized"});
        let (bad, _, _) = raw(
            &router,
            Method::POST,
            &first,
            Some(json!({"runId":id,"toolCallId":"missing"})),
        )
        .await?;
        assert_eq!(bad, StatusCode::CONFLICT);
        let (wrong, _, _) = raw(
            &router,
            Method::POST,
            &first.replace("workflow-builder", "code-agent"),
            Some(decision.clone()),
        )
        .await?;
        assert!(!wrong.is_success());
        let (a, b) = tokio::join!(
            raw(&router, Method::POST, &first, Some(decision.clone())),
            raw(&router, Method::POST, &first, Some(decision))
        );
        let mut statuses = [a?.0, b?.0];
        statuses.sort();
        assert_eq!(statuses, [StatusCode::OK, StatusCode::CONFLICT]);
        assert_eq!(captured.lock().unwrap().len(), 1);
        let (_, pending) = send(&router, Method::GET, &list, None).await?;
        assert_eq!(
            pending["runs"][0]["toolCalls"][0]["toolCallId"], "list",
            "{pending}"
        );
        let final_body = json!({"runId":id,"toolCallId":"list","resumeData":{"approved":true}});
        let route = format!("{path}/{final_route}");
        let (status, _, bytes) =
            raw(&router, Method::POST, &route, Some(final_body.clone())).await?;
        let output = std::str::from_utf8(&bytes)?;
        assert_eq!(status, StatusCode::OK, "{output}");
        assert!(output.contains("Saved."), "{output}");
        if action == "stream" {
            assert_eq!(output.matches("data: [DONE]").count(), 1);
            let (_, _, replayed) = raw(
                &router,
                Method::POST,
                &format!("{path}/observe"),
                Some(json!({"runId":id})),
            )
            .await?;
            let replay = std::str::from_utf8(&replayed)?;
            assert!(
                replay.contains("tool-call-approval") && replay.contains("Saved."),
                "{replay}"
            );
        }
        assert_eq!(
            send(&router, Method::GET, &lookup, None).await?.0,
            if approve {
                StatusCode::OK
            } else {
                StatusCode::NOT_FOUND
            }
        );
        assert_eq!(send(&router, Method::GET, &list, None).await?.1["total"], 0);
        assert!(
            !raw(&router, Method::POST, &route, Some(final_body))
                .await?
                .0
                .is_success()
        );
        let requests = captured.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let saved = requests[1]["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["type"] == "function_call_output" && v["call_id"] == "save")
            .unwrap();
        let result: Value = serde_json::from_str(saved["output"].as_str().unwrap())?;
        if approve {
            assert_eq!(result, json!({"ok":true,"id":id}));
        } else {
            assert_eq!(result["error"], "not authorized");
        }
        task.abort();
    }
    Ok(())
}
