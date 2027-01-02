use super::*;
use std::os::unix::fs::symlink;

const FILE: &str = "/api/agents/planner/plans/file";
const PLAN: &str = ".artifacts/plans/issue-42.md";
const V4_PLAN: &str = ".legacycode/plans/nested/example.md";
const COMPAT_PLAN: &str = ".scarlettcode/plans/example.md";
const EARLIER_PLAN: &str = ".mastracode/plans/nested/example.md";

#[tokio::test]
async fn stored_agent_workspace_reference_is_limited_to_its_project() -> TestResult {
    let fx = Fixture::new().await?;
    fs::create_dir_all(fx.checkout.join(".artifacts/plans"))?;
    fs::write(fx.checkout.join(PLAN), "# Project A plan\n")?;
    let skill = fx.checkout.join(".agents/skills/demo-skill");
    fs::create_dir_all(&skill)?;
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: demo-skill\ndescription: Project A skill\n---\n\nProject A instructions.\n",
    )?;
    fx.publish().await?;
    let other = "7b000000-0000-4000-8000-000000000007";
    sqlx::query(
        "INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at) \
         VALUES ($1::uuid,'local','local','Project B',now(),now())",
    )
    .bind(other)
    .execute(&fx.pool)
    .await?;
    let (status, created) = fx
        .request(
            Method::POST,
            "/api/stored/agents",
            Some(json!({
                "id":"planner",
                "name":"Planner",
                "instructions":"Plan",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "tools":{"plan":{"id":"submit_plan"}},
                "workspace":{"type":"id","workspaceId":KEY},
                "autoPublish":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, created) = fx
        .request_project(
            Method::POST,
            "/api/stored/agents",
            Some(json!({
                "id":"planner",
                "name":"Planner",
                "instructions":"Plan",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "tools":{"plan":{"id":"submit_plan"}},
                "autoPublish":true
            })),
            other,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    sqlx::query(
        "UPDATE scarlett_agent_versions SET workspace=$1::jsonb \
         WHERE \"agentId\"='planner' AND org_id='local' AND project_id=$2::uuid",
    )
    .bind(json!({"type":"id","workspaceId":KEY}))
    .bind(other)
    .execute(&fx.pool)
    .await?;
    let plan = format!("{FILE}?path={PLAN}");
    let (status, own_plan) = fx.request(Method::GET, &plan, None).await?;
    assert_eq!(status, StatusCode::OK, "{own_plan}");
    assert_eq!(own_plan["content"], "# Project A plan\n");
    let (status, own_skill) = fx
        .request(Method::GET, "/api/agents/planner/skills/demo-skill", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{own_skill}");
    assert_eq!(own_skill["instructions"], "Project A instructions.");
    let (status, own_detail) = fx.request(Method::GET, "/api/agents/planner", None).await?;
    assert_eq!(status, StatusCode::OK, "{own_detail}");
    assert_eq!(own_detail["workspaceId"], KEY);
    assert_eq!(
        own_detail["workspaceTools"],
        json!(["view", "file_stat", "find_files", "search_content"])
    );
    let (status, own_list) = fx.request(Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{own_list}");
    assert_eq!(own_list["planner"]["workspaceId"], KEY);

    let (status, foreign_plan) = fx.request_project(Method::GET, &plan, None, other).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_plan}");
    let (status, foreign_skill) = fx
        .request_project(
            Method::GET,
            "/api/agents/planner/skills/demo-skill",
            None,
            other,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_skill}");
    let (status, foreign_detail) = fx
        .request_project(Method::GET, "/api/agents/planner", None, other)
        .await?;
    assert_eq!(status, StatusCode::OK, "{foreign_detail}");
    assert!(
        foreign_detail.get("workspaceId").is_none(),
        "{foreign_detail}"
    );
    assert_eq!(foreign_detail["workspaceTools"], json!([]));
    let (status, foreign_list) = fx
        .request_project(Method::GET, "/api/agents", None, other)
        .await?;
    assert_eq!(status, StatusCode::OK, "{foreign_list}");
    assert!(
        foreign_list["planner"].get("workspaceId").is_none(),
        "{foreign_list}"
    );
    assert_eq!(foreign_list["planner"]["workspaceTools"], json!([]));
    Ok(())
}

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
        fx.request(Method::GET, &format!("{FILE}?path={V4_PLAN}"), None)
            .await?,
        (
            StatusCode::OK,
            json!({"path":V4_PLAN,"content":"# V4 plan\n"})
        )
    );
    assert_eq!(
        fx.request(Method::GET, &format!("{FILE}?path={COMPAT_PLAN}"), None)
            .await?,
        (
            StatusCode::OK,
            json!({"path":COMPAT_PLAN,"content":"# Compatible plan\n"})
        )
    );
    assert_eq!(
        fx.request(Method::GET, &format!("{FILE}?path={EARLIER_PLAN}"), None)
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
