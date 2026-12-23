use super::*;
use std::os::unix::fs::symlink;

const FILE: &str = "/api/agents/planner/plans/file";
const PLAN: &str = ".artifacts/plans/issue-42.md";
const V4_PLAN: &str = ".legacycode/plans/nested/example.md";
const COMPAT_PLAN: &str = ".scarlettcode/plans/example.md";
const EARLIER_PLAN: &str = ".mastracode/plans/nested/example.md";

async fn create_planner(fx: &Fixture, bound: bool) -> TestResult<Value> {
    let mut body = json!({"id":"planner","name":"Planner","instructions":"Plan",
        "model":{"provider":"openai","name":"gpt-4o-mini"},"tools":{"plan":{"id":"submit_plan"}}});
    if bound {
        body["workspace"] = json!({"type":"id","workspaceId":KEY});
    }
    let (status, created) = fx
        .request(Method::POST, "/api/stored/agents", Some(body))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    Ok(created)
}

#[tokio::test]
async fn submitted_plan_uses_the_selected_version_and_registered_checkout() -> TestResult {
    let fx = Fixture::new().await?;
    let original = create_planner(&fx, false).await?;
    let first = original["activeVersionId"]
        .as_str()
        .ok_or("initial version")?;
    let uri = format!("{FILE}?path={PLAN}");
    let missing = (
        StatusCode::NOT_FOUND,
        json!({"error":"No workspace filesystem configured"}),
    );
    assert_eq!(fx.request(Method::GET, &uri, None).await?, missing);
    assert_eq!(
        fx.request(Method::GET, &format!("{FILE}?path=wrong.md"), None)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    let (status, updated) = fx
        .request(
            Method::PATCH,
            "/api/stored/agents/planner",
            Some(json!({
                "workspace":{"type":"id","workspaceId":KEY}, "autoPublish":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(fx.request(Method::GET, &uri, None).await?, missing);
    fs::create_dir_all(fx.checkout.join(".artifacts/plans"))?;
    fs::write(fx.checkout.join(PLAN), "# Current plan\n")?;
    fs::create_dir_all(fx.checkout.join(".legacycode/plans/nested"))?;
    fs::write(fx.checkout.join(V4_PLAN), "# V4 plan\n")?;
    fs::create_dir_all(fx.checkout.join(".scarlettcode/plans"))?;
    fs::write(fx.checkout.join(COMPAT_PLAN), "# Compatible plan\n")?;
    fs::create_dir_all(fx.checkout.join(".mastracode/plans/nested"))?;
    fs::write(fx.checkout.join(EARLIER_PLAN), "# Earlier plan\n")?;
    fx.publish().await?;
    assert_eq!(
        fx.request(Method::GET, &uri, None).await?,
        (
            StatusCode::OK,
            json!({"path":PLAN,"content":"# Current plan\n"})
        )
    );
    assert_eq!(
        fx.request(
            Method::GET,
            &format!("{FILE}?path={V4_PLAN}"),
            None
        )
        .await?,
        (
            StatusCode::OK,
            json!({"path":V4_PLAN,"content":"# V4 plan\n"})
        )
    );
    assert_eq!(
        fx.request(
            Method::GET,
            &format!("{FILE}?path={COMPAT_PLAN}"),
            None
        )
        .await?,
        (
            StatusCode::OK,
            json!({"path":COMPAT_PLAN,"content":"# Compatible plan\n"})
        )
    );
    assert_eq!(
        fx.request(
            Method::GET,
            &format!("{FILE}?path={EARLIER_PLAN}"),
            None
        )
        .await?,
        (
            StatusCode::OK,
            json!({"path":EARLIER_PLAN,"content":"# Earlier plan\n"})
        )
    );
    assert_eq!(
        fx.request(
            Method::GET,
            &format!("{uri}&status=draft&versionId={first}"),
            None
        )
        .await?,
        missing
    );
    assert_eq!(
        fx.request(Method::GET, &format!("{uri}&versionId=unknown"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, detail) = fx
        .request(
            Method::GET,
            &format!("/api/agents/planner?versionId={first}"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert!(detail.get("resolvedVersionId").is_none());
    assert_eq!(detail["activeVersionId"], updated["resolvedVersionId"]);
    assert_eq!(detail["hasDraft"], true);
    assert!(detail["workspace"].is_null());
    sqlx::query("UPDATE source_control_sessions SET user_id='another' WHERE id=$1::uuid")
        .bind(ROW)
        .execute(&fx.pool)
        .await?;
    assert_eq!(fx.request(Method::GET, &uri, None).await?, missing);
    Ok(())
}

#[tokio::test]
async fn plan_read_requires_capability_and_rejects_invalid_or_oversized_paths() -> TestResult {
    let fx = Fixture::new().await?;
    create_planner(&fx, true).await?;
    fx.publish().await?;
    let plans = fx.checkout.join(".artifacts/plans");
    fs::create_dir_all(&plans)?;
    fs::write(fx.checkout.join("private.md"), "not a plan")?;
    symlink("../../private.md", plans.join("escape.md"))?;
    fs::File::create(plans.join("large.md"))?.set_len(1_048_577)?;
    assert_eq!(
        fx.request(Method::GET, FILE, None).await?.0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fx.request(
            Method::GET,
            &format!("{FILE}?path=.scarlettcode/plans/missing.md"),
            None
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );
    for (id, error) in [
        ("absent", "Agent with id absent not found"),
        ("code-agent", "Plan capability not found"),
    ] {
        let path = format!("/api/agents/{id}/plans/file?path={PLAN}");
        assert_eq!(
            fx.request(Method::GET, &path, None).await?,
            (StatusCode::NOT_FOUND, json!({"error":error}))
        );
    }
    for (tail, expected) in [
        ("../private.md", StatusCode::BAD_REQUEST),
        ("%2e%2e%2Fprivate.md", StatusCode::BAD_REQUEST),
        ("nested//file.md", StatusCode::BAD_REQUEST),
        ("file.txt", StatusCode::BAD_REQUEST),
        ("file%5cname.md", StatusCode::BAD_REQUEST),
        ("file%00.md", StatusCode::BAD_REQUEST),
        ("nested/issue-42.md", StatusCode::BAD_REQUEST),
        ("missing.md", StatusCode::NOT_FOUND),
        ("escape.md", StatusCode::FORBIDDEN),
        ("large.md", StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let (status, body) = fx
            .request(
                Method::GET,
                &format!("{FILE}?path=.artifacts/plans/{tail}"),
                None,
            )
            .await?;
        assert_eq!(status, expected, "{tail}: {body}");
    }
    Ok(())
}
