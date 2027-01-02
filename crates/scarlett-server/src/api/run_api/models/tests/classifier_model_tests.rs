use super::*;

#[tokio::test]
async fn classification_rejects_provider_labels_outside_the_definition()
-> Result<(), Box<dyn std::error::Error>> {
    let db = crate::units::observability_traces::delta_tests::fixture().await?;
    let credentials = Arc::new(FakeCredentials::default());
    let llm = Arc::new(FakeLlm::default());
    let service = ModelsService::new(
        Arc::new(Catalog {
            providers: vec![provider("acme", vec![model("acme-large")])],
        }),
        credentials.clone(),
        llm.clone(),
    );
    let app = super::super::super::classifiers::router(db.pool.clone(), service);
    let project_id = uuid::Uuid::parse_str("00000000-0000-4000-8000-000000000001")?;
    let project = Caller {
        org_id: "local".into(),
        user_id: "local".into(),
        project_id: project_id.to_string(),
        scope: crate::units::contract::ProjectScope::new("local", project_id),
    };
    credentials.insert(
        &project,
        Credential {
            provider: "acme".into(),
            secret: KEY.into(),
            issue: None,
        },
    );
    let scoped = |method, path, body| {
        let mut req = request(method, path, "local", Some(body));
        req.extensions_mut().insert(project.clone());
        req
    };
    let (status, _, response) = send(
        &app,
        scoped(
            Method::POST,
            "/api/v1/classifiers",
            json!({
                "name":"Triage", "provider":"acme", "model":"acme-large",
                "instructions":"Classify urgency", "labels":["urgent","routine"]
            }),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{response}");
    let classifier: Value = serde_json::from_str(&response)?;
    let id = classifier["id"].as_str().ok_or("missing classifier id")?;
    let path = format!("/api/v1/classifiers/{id}/classify");
    for (output, expected) in [
        (json!({"label":"urgent"}), StatusCode::OK),
        (json!({"label":"routine"}), StatusCode::OK),
        (json!({"label":"unknown"}), StatusCode::BAD_GATEWAY),
        (
            json!({"label":"urgent","extra":true}),
            StatusCode::BAD_GATEWAY,
        ),
    ] {
        *llm.completion_result
            .lock()
            .map_err(|_| "provider fixture poisoned")? = Some(Ok(Completion {
            response: json!({}),
            output: Some(output.clone()),
        }));
        let (status, _, response) = send(
            &app,
            scoped(Method::POST, path.as_str(), json!({"input":"A report"})),
        )
        .await;
        assert_eq!(status, expected, "{response}");
        if expected == StatusCode::OK {
            assert_eq!(
                serde_json::from_str::<Value>(&response)?,
                json!({"classifier_id":id,"label":output["label"]})
            );
        }
    }
    Ok(())
}
