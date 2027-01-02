use super::{AGENT, CONFIGURED_INSTRUCTIONS, Fixture, OWNER, RESPONSES, TestResult, config};
use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

pub(super) async fn check_response_lineage(fixture: &Fixture) -> TestResult {
    fixture.seed(config("lineage-mismatch-agent")).await?;
    let (status, root) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":AGENT,"input":"Lineage root.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{root}");
    let root_id = root["id"].as_str().ok_or("missing root response id")?;
    let conversation = root["conversation_id"]
        .as_str()
        .ok_or("missing root conversation id")?;
    let (owner, message_owner): (String, String) = sqlx::query_as(
        r#"
        SELECT t."resourceId", m."resourceId" FROM public.scarlett_threads t
        JOIN public.scarlett_messages m ON m.thread_id=t.id WHERE t.id=$1 AND m.id=$2
    "#,
    )
    .bind(conversation)
    .bind(root_id)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!((owner.as_str(), message_owner.as_str()), ("local", "local"));

    let child_body = json!({"input":"Lineage child.","previous_response_id":root_id,
        "conversation_id":conversation,"store":true});
    let (status, child) = fixture
        .send(Method::POST, RESPONSES, None, Some(child_body))
        .await?;
    assert_eq!(status, StatusCode::OK, "{child}");
    let child_id = child["id"].as_str().ok_or("missing child response id")?;
    let inferred_agent: String =
        sqlx::query_scalar("SELECT agent_id FROM public.scarlett_responses WHERE response_id=$1")
            .bind(child_id)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(inferred_agent, AGENT);
    assert_eq!(child["previous_response_id"], root_id);
    assert_eq!(child["conversation_id"], conversation);

    let (status, branch) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":AGENT,"input":"Lineage branch.","previous_response_id":root_id,
                "conversation_id":conversation,"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{branch}");
    assert_eq!(branch["previous_response_id"], root_id);
    assert_eq!(branch["conversation_id"], conversation);

    let before_rejections = fixture.counts().await?;
    let responses_before_rejections = response_count(fixture).await?;
    for (body, expected) in [
        (
            json!({"agent_id":AGENT,"input":"Conversation without parent.",
            "conversation_id":conversation,"store":true}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"input":"Wrong conversation.","previous_response_id":root_id,
            "conversation_id":"different-conversation","store":true}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"input":"Wrong agent.","agent_id":"lineage-mismatch-agent",
            "previous_response_id":root_id,"conversation_id":conversation,"store":true}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"input":"Missing previous.","previous_response_id":"msg_missing_lineage",
            "conversation_id":conversation,"store":true}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, body) = fixture
            .send(Method::POST, RESPONSES, None, Some(body))
            .await?;
        assert_eq!(status, expected, "{body}");
    }
    // A foreign previous_response_id is hidden by the lookup itself
    // (storage::lookup returns Ok(None) for caller != row.resource_id), so this
    // continuation is 404 BRANCH_NOT_FOUND regardless of the storage_error mapping.
    // It does not exercise the create-time ownership denial; that is pinned in
    // check_lifecycle with a foreign conversation_id, which must stay 403.
    let (status, denied) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "input":"Foreign continuation.","previous_response_id":root_id,
                "conversation_id":conversation,"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(denied["error"]["code"], "BRANCH_NOT_FOUND");
    assert_eq!(fixture.counts().await?, before_rejections);
    assert_eq!(response_count(fixture).await?, responses_before_rejections);

    let (status, private_root) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":"private-agent","input":"Private lineage root.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{private_root}");
    let (status, invisible) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "input":"Invisible continuation.","previous_response_id":private_root["id"],
                "conversation_id":private_root["conversation_id"],"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{invisible}");
    let private_path = format!(
        "{RESPONSES}/{}",
        private_root["id"]
            .as_str()
            .ok_or("private response id missing")?
    );
    let (status, invisible_get) = fixture
        .send(Method::GET, &private_path, Some(OWNER), None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{invisible_get}");

    let path = format!("{RESPONSES}/{root_id}");
    assert_eq!(
        fixture.send(Method::GET, &path, Some(OWNER), None).await?.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .send(Method::GET, &path, Some("other-resource"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture.send(Method::DELETE, &path, None, None).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        fixture.send(Method::GET, &path, None, None).await?.0,
        StatusCode::NOT_FOUND
    );
    let (status, missing_parent) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "input":"Deleted parent.","previous_response_id":root_id,
                "conversation_id":conversation,"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_parent}");
    let child_path = format!("{RESPONSES}/{child_id}");
    let (status, fetched_child) = fixture.send(Method::GET, &child_path, None, None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched_child}");
    assert_eq!(fetched_child, child);
    let before_invalid_replay = fixture.counts().await?;
    let responses_before_invalid_replay = response_count(fixture).await?;
    let (status, invalidated) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "input":"Descendant cannot replay.","previous_response_id":child_id,
                "conversation_id":conversation,"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{invalidated}");
    assert_eq!(fixture.counts().await?, before_invalid_replay);
    assert_eq!(
        response_count(fixture).await?,
        responses_before_invalid_replay
    );
    Ok(())
}

pub(super) async fn check_inflight_deletion(fixture: &Fixture) -> TestResult {
    let (status, inflight_root) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":AGENT,"input":"In-flight root.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{inflight_root}");
    let inflight_id = inflight_root["id"]
        .as_str()
        .ok_or("missing in-flight root id")?;
    let before = fixture.counts().await?;
    let responses_before = response_count(fixture).await?;
    let (status, invalidated) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "input":"Delete during provider call.","previous_response_id":inflight_id,
                "conversation_id":inflight_root["conversation_id"],"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{invalidated}");
    assert_eq!(fixture.counts().await?, (before.0, before.1 - 1));
    assert_eq!(response_count(fixture).await?, responses_before - 1);
    let (status, deleted_parent) = fixture
        .send(
            Method::GET,
            &format!("{RESPONSES}/{inflight_id}"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{deleted_parent}");
    Ok(())
}

pub(super) async fn response_count(fixture: &Fixture) -> TestResult<i64> {
    Ok(
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_responses")
            .fetch_one(&fixture.pool)
            .await?,
    )
}

pub(super) fn assert_wire_message(message: &Value, role: &str, expected_text: &str) {
    assert_eq!(message["role"], role, "{message}");
    match &message["content"] {
        Value::String(text) => assert_eq!(text, expected_text, "{message}"),
        Value::Array(parts) => {
            assert_eq!(parts.len(), 1, "{message}");
            assert!(
                matches!(
                    parts[0]["type"].as_str(),
                    Some("input_text" | "output_text" | "text")
                ),
                "{message}"
            );
            assert_eq!(parts[0]["text"], expected_text, "{message}");
        }
        other => panic!("unexpected provider content: {other}"),
    }
}

pub(super) fn assert_wire_history(request: &Value, expected: &[(&str, &str)]) {
    let input = request["input"].as_array().expect("provider input array");
    assert_eq!(input.len(), expected.len() + 1, "{request}");
    assert_eq!(
        input[0],
        json!({"role":"system","content":CONFIGURED_INSTRUCTIONS})
    );
    for (message, (role, text)) in input.iter().skip(1).zip(expected) {
        assert_wire_message(message, role, text);
    }
}
