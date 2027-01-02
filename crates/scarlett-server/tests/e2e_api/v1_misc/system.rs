use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Stack};

macro_rules! check {
    ($failures:expr, $result:expr) => {
        if let Err(error) = $result {
            $failures.push(error.to_string());
        }
    };
}

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn expect_error(call: &Call, status: u16, title: &str, detail: &str, code: Option<&str>, what: &str)
-> anyhow::Result<()> {
    let entry = &call.json["errors"][0];
    let status_text = status.to_string();
    let expected_code = code.map(|code| json!(code));
    let request_id = call.json["request_id"].as_str();
    anyhow::ensure!(
        call.status == status
            && entry["status"].as_str() == Some(status_text.as_str())
            && entry["title"].as_str() == Some(title)
            && entry["detail"].as_str() == Some(detail)
            && entry.get("code") == expected_code.as_ref()
            && request_id.is_some()
            && entry["request_id"].as_str() == request_id
            && call
                .headers
                .get("x-request-id")
                .and_then(|value| value.to_str().ok())
                == request_id
            && call.json["errors"].as_array().is_some_and(|errors| errors.len() == 1),
        "{what}: expected exact {status} error `{detail}`, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn expect_variable(
    call: &Call,
    name: &str,
    value: &str,
    description: Option<&str>,
    what: &str,
) -> anyhow::Result<Value> {
    expect(call, 200, what)?;
    let variable = &call.json;
    let expected_description = description.map(|description| json!(description));
    anyhow::ensure!(
        variable["name"].as_str() == Some(name)
            && variable["value"].as_str() == Some(value)
            && variable.get("description") == expected_description.as_ref()
            && variable["created_at"].as_str().is_some_and(|stamp| stamp.ends_with('Z'))
            && variable["updated_at"].as_str().is_some_and(|stamp| stamp.ends_with('Z')),
        "{what}: unexpected variable payload {}",
        call.text
    );
    Ok(variable.clone())
}

async fn stored_count(stack: &Stack, project: uuid::Uuid, name: &str) -> anyhow::Result<i64> {
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM scarlett_api_variables \
         WHERE org_id = 'local' AND project_id = $1 AND name = $2",
    )
    .bind(project.to_string())
    .bind(name)
    .fetch_one(stack.pool())
    .await?)
}

async fn member(stack: &Stack, name: &str) -> anyhow::Result<(uuid::Uuid, Caller)> {
    let project = stack.project(name).await?;
    let caller = Caller::token(&stack.token(&[project]).await?, project);
    Ok((project, caller))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn variables_round_trip_with_exact_values_and_persistent_effects() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("system-vars-roundtrip").await?;
    let caller = Caller::token(&stack.token(&[project]).await?, project);
    let mut failures = Vec::new();

    let listed = stack.get(&caller, "/api/v1/variables").await?;
    check!(failures, expect(&listed, 200, "empty list").and_then(|_| {
        anyhow::ensure!(
            listed.json == json!({"data": []}),
            "empty list: expected exactly no variables, got {}",
            listed.text
        );
        Ok(())
    }));

    let created = stack
        .post(
            &caller,
            "/api/v1/variables",
            &json!({"name":"DEPLOY_ENV","value":"staging","description":"Deployment target"}),
        )
        .await?;
    let created = expect_variable(&created, "DEPLOY_ENV", "staging", Some("Deployment target"), "create")
        .unwrap_or_else(|error| {
            failures.push(error.to_string());
            Value::Null
        });
    if stored_count(&stack, project, "DEPLOY_ENV").await? != 1 {
        failures.push("create: no persisted variable row".to_owned());
    }

    let fetched = stack.get(&caller, "/api/v1/variables/DEPLOY_ENV").await?;
    check!(failures, expect_variable(&fetched, "DEPLOY_ENV", "staging", Some("Deployment target"), "get")
        .and_then(|variable| {
            anyhow::ensure!(variable["created_at"] == created["created_at"], "get: created_at changed between create and get");
            Ok(())
        }));

    let updated = stack
        .put(&caller, "/api/v1/variables/DEPLOY_ENV", &json!({"value":"production"}))
        .await?;
    check!(failures, expect_variable(&updated, "DEPLOY_ENV", "production", Some("Deployment target"), "update")
        .and_then(|variable| {
            anyhow::ensure!(variable["created_at"] == created["created_at"], "update: created_at changed");
            Ok(())
        }));

    let described = stack
        .put(
            &caller,
            "/api/v1/variables/DEPLOY_ENV",
            &json!({"value":"qa","description":"QA environment"}),
        )
        .await?;
    check!(failures, expect_variable(&described, "DEPLOY_ENV", "qa", Some("QA environment"), "update description"));

    let listed = stack.get(&caller, "/api/v1/variables").await?;
    check!(failures, expect(&listed, 200, "list after updates").and_then(|_| {
        anyhow::ensure!(
            listed.json["data"].as_array().is_some_and(|rows| {
                rows.len() == 1
                    && rows[0]["name"].as_str() == Some("DEPLOY_ENV")
                    && rows[0]["value"].as_str() == Some("qa")
                    && rows[0]["description"].as_str() == Some("QA environment")
            }),
            "list after updates: expected exactly the updated variable, got {}",
            listed.text
        );
        Ok(())
    }));

    let removed = stack.delete(&caller, "/api/v1/variables/DEPLOY_ENV").await?;
    check!(failures, expect(&removed, 204, "delete").and_then(|_| {
        anyhow::ensure!(removed.bytes.is_empty(), "delete: expected an empty 204 body, got {}", removed.text);
        Ok(())
    }));
    if stored_count(&stack, project, "DEPLOY_ENV").await? != 0 {
        failures.push("delete: variable row still persisted".to_owned());
    }

    let gone = stack.get(&caller, "/api/v1/variables/DEPLOY_ENV").await?;
    check!(failures, expect_error(&gone, 404, "Not Found", "variable not found: DEPLOY_ENV", None, "get deleted"));

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn variables_reject_invalid_names_values_and_bodies_with_exact_errors() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let (project, caller) = member(&stack, "system-vars-validation").await?;
    let mut failures = Vec::new();

    let cases: Vec<(Call, u16, &str, &str, &str)> = vec![
        (
            stack.post(&caller, "/api/v1/variables", &json!({"name":"1BAD","value":"x"})).await?,
            400,
            "Bad Request",
            "invalid variable name",
            "create invalid name",
        ),
        (
            stack.get(&caller, "/api/v1/variables/1BAD").await?,
            400,
            "Bad Request",
            "invalid variable name",
            "get invalid name",
        ),
        (
            stack.put(&caller, "/api/v1/variables/1BAD", &json!({"value":"x"})).await?,
            400,
            "Bad Request",
            "invalid variable name",
            "update invalid name",
        ),
        (
            stack.delete(&caller, "/api/v1/variables/1BAD").await?,
            400,
            "Bad Request",
            "invalid variable name",
            "delete invalid name",
        ),
        (
            stack
                .post(&caller, "/api/v1/variables", &json!({"name":"HAS_NUL","value":"a\u{0}b"}))
                .await?,
            400,
            "Bad Request",
            "value contains a NUL character",
            "create NUL value",
        ),
        (
            stack
                .post(
                    &caller,
                    "/api/v1/variables",
                    &json!({"name":"HAS_NUL","value":"ok","description":"a\u{0}b"}),
                )
                .await?,
            400,
            "Bad Request",
            "description contains a NUL character",
            "create NUL description",
        ),
        (
            stack.put(&caller, "/api/v1/variables/NO_SUCH", &json!({"value":"x"})).await?,
            404,
            "Not Found",
            "variable not found: NO_SUCH",
            "update missing variable",
        ),
        (
            stack.delete(&caller, "/api/v1/variables/NO_SUCH").await?,
            404,
            "Not Found",
            "variable not found: NO_SUCH",
            "delete missing variable",
        ),
        (
            stack
                .send(
                    &caller,
                    "POST",
                    "/api/v1/variables",
                    Some(b"{not json".to_vec()),
                    "application/json",
                    &[],
                )
                .await?,
            400,
            "Bad Request",
            "Invalid request body",
            "malformed create body",
        ),
        (
            stack
                .post(&caller, "/api/v1/variables", &json!({"name":"NO_VALUE"}))
                .await?,
            400,
            "Bad Request",
            "Invalid request body",
            "create body missing value",
        ),
        (
            stack
                .post(&caller, "/api/v1/variables", &json!({"value":"x"}))
                .await?,
            400,
            "Bad Request",
            "Invalid request body",
            "create body missing name",
        ),
    ];

    for (call, status, title, detail, what) in cases {
        check!(failures, expect_error(&call, status, title, detail, None, what));
    }
    if stored_count(&stack, project, "HAS_NUL").await? != 0
        || stored_count(&stack, project, "1BAD").await? != 0
        || stored_count(&stack, project, "NO_VALUE").await? != 0
    {
        failures.push("validation: a rejected variable was persisted".to_owned());
    }

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn variables_stay_in_their_project_and_refuse_unauthorized_or_foreign_callers() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project_a = stack.project("system-vars-a").await?;
    let project_b = stack.project("system-vars-b").await?;
    let a = Caller::token(&stack.token(&[project_a]).await?, project_a);
    let b = Caller::token(&stack.token(&[project_b]).await?, project_b);
    let mut failures = Vec::new();

    let created = stack
        .post(&a, "/api/v1/variables", &json!({"name":"PRIVATE_KEY","value":"alpha"}))
        .await?;
    check!(failures, expect_variable(&created, "PRIVATE_KEY", "alpha", None, "create for project A"));

    let other_list = stack.get(&b, "/api/v1/variables").await?;
    check!(failures, expect(&other_list, 200, "project B list").and_then(|_| {
        anyhow::ensure!(other_list.json == json!({"data": []}), "project B sees project A variables: {}", other_list.text);
        Ok(())
    }));

    for (call, what) in [
        (stack.get(&b, "/api/v1/variables/PRIVATE_KEY").await?, "foreign get"),
        (stack.put(&b, "/api/v1/variables/PRIVATE_KEY", &json!({"value":"hijack"})).await?, "foreign update"),
        (stack.delete(&b, "/api/v1/variables/PRIVATE_KEY").await?, "foreign delete"),
    ] {
        check!(failures, expect_error(&call, 404, "Not Found", "variable not found: PRIVATE_KEY", None, what));
    }

    let project_a_header = project_a.to_string();
    let foreign_scope = stack
        .send(
            &b,
            "GET",
            "/api/v1/variables",
            None,
            "application/json",
            &[("x-scarlett-project", project_a_header.as_str())],
        )
        .await?;
    check!(failures, expect_error(
        &foreign_scope,
        404,
        "Not Found",
        "Project not found.",
        Some("project_not_found"),
        "token of project B requesting project A scope",
    ));

    let anonymous = stack.get(&Caller::Anonymous, "/api/v1/variables").await?;
    check!(failures, expect_error(
        &anonymous,
        401,
        "Unauthorized",
        "Authentication required.",
        None,
        "anonymous list",
    ));
    let bare = stack.get(&Caller::Bare, "/api/v1/variables").await?;
    check!(failures, expect_error(
        &bare,
        401,
        "Unauthorized",
        "Authentication required.",
        None,
        "credential-less list",
    ));

    let no_project = stack.get(&Caller::local(), "/api/v1/variables").await?;
    check!(failures, expect_error(
        &no_project,
        400,
        "Bad Request",
        "Select a project with X-Scarlett-Project.",
        Some("project_required"),
        "authenticated request without a project header",
    ));

    let kept = stack.get(&a, "/api/v1/variables/PRIVATE_KEY").await?;
    check!(failures, expect_variable(&kept, "PRIVATE_KEY", "alpha", None, "project A value after foreign attempts"));

    anyhow::ensure!(failures.is_empty(), "{}", failures.join("\n"));
    Ok(())
}
